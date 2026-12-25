//! Stand-ins used to replace a running player without stopping the audio device.
//!
//! See [`crate::player::Player::adopt`]. The control thread keeps an [`InstanceManifest`]
//! describing the plugin instances that live on the audio thread. A replacement player is built
//! around [`Handoff`] stand-ins made from that manifest, and the audio thread then moves the real
//! instances across at a block boundary. Nothing is reloaded, no editor window closes and reverb
//! and delay tails keep ringing.

use std::collections::HashMap;

use ai_daw_plugin_api::{
    ParamId, ParamInfo, Plugin, PluginDescriptor, PluginError, ProcessContext, TimedMidiEvent,
};

use crate::model::TrackId;
use crate::player::ReusableInstances;
use crate::schedule::ScheduledEvents;

/// What the control thread needs to know about one live instance.
#[derive(Debug, Clone)]
pub struct InstanceInfo {
    descriptor: PluginDescriptor,
    latency: usize,
    sidechain: u8,
    /// Missing plugins are rebuilt from the registry instead of being carried over.
    placeholder: bool,
    /// Parameter values the project last asked for.
    params: HashMap<String, f32>,
}

impl InstanceInfo {
    /// Snapshot an instance (control thread only: allocates).
    pub(crate) fn of(plugin: &dyn Plugin, params: HashMap<String, f32>) -> Self {
        InstanceInfo {
            descriptor: plugin.descriptor(),
            latency: plugin.latency_samples(),
            sidechain: plugin.sidechain_channels(),
            placeholder: plugin.is_placeholder(),
            params,
        }
    }
}

/// Latency of one live instance, measured on the audio thread during a swap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LatencyReport {
    pub track: TrackId,
    /// `None` = the instrument, `Some(i)` = effect `i`.
    pub effect: Option<usize>,
    pub latency: usize,
}

/// Control-side record of every instance owned by the running player.
#[derive(Debug, Clone, Default)]
pub struct InstanceManifest {
    pub(crate) instruments: HashMap<TrackId, InstanceInfo>,
    /// Track 0 holds the master chain.
    pub(crate) effects: HashMap<TrackId, Vec<InstanceInfo>>,
}

/// Parameter maps of a schedule, captured before the schedule moves into the player.
pub(crate) struct ParamBook {
    instruments: HashMap<TrackId, HashMap<String, f32>>,
    effects: HashMap<TrackId, Vec<HashMap<String, f32>>>,
}

fn collect(params: impl IntoIterator<Item = (String, f32)>) -> HashMap<String, f32> {
    params.into_iter().collect()
}

impl ParamBook {
    pub(crate) fn of(schedule: &ScheduledEvents) -> Self {
        let mut instruments = HashMap::new();
        let mut effects = HashMap::new();
        for track in &schedule.tracks {
            if let Some(inst) = &track.instrument {
                instruments.insert(track.track_id, collect(inst.params.clone()));
            }
            effects.insert(
                track.track_id,
                track.effects.iter().map(|fx| collect(fx.params.clone())).collect(),
            );
        }
        effects.insert(
            TrackId(0),
            schedule.master_effects.iter().map(|fx| collect(fx.params.clone())).collect(),
        );
        ParamBook { instruments, effects }
    }

    pub(crate) fn instrument(&mut self, track: TrackId) -> HashMap<String, f32> {
        self.instruments.remove(&track).unwrap_or_default()
    }

    pub(crate) fn effect(&mut self, track: TrackId, index: usize) -> HashMap<String, f32> {
        self.effects
            .get_mut(&track)
            .and_then(|chain| chain.get_mut(index))
            .map(std::mem::take)
            .unwrap_or_default()
    }
}

#[cfg_attr(not(feature = "realtime"), allow(dead_code))]
impl InstanceManifest {
    /// Stand-ins for every live instance, in the shape the player constructor already accepts.
    pub(crate) fn stand_ins(&self) -> ReusableInstances {
        let stand_in = |info: &InstanceInfo| -> Box<dyn Plugin> { Box::new(Handoff::new(info)) };
        ReusableInstances {
            instruments: self.instruments.iter().map(|(id, i)| (*id, stand_in(i))).collect(),
            effects: self
                .effects
                .iter()
                .map(|(id, chain)| (*id, chain.iter().map(stand_in).collect()))
                .collect(),
        }
    }

    /// Forget a track, so the next swap builds its plugins from scratch.
    pub fn forget_track(&mut self, track: TrackId) {
        self.instruments.remove(&track);
        self.effects.remove(&track);
    }

    /// Record a parameter write that went straight to a live instance.
    pub(crate) fn note_param(
        &mut self,
        track: TrackId,
        effect: Option<usize>,
        param: &str,
        value: f32,
    ) {
        let info = match effect {
            None => self.instruments.get_mut(&track),
            Some(index) => self.effects.get_mut(&track).and_then(|c| c.get_mut(index)),
        };
        if let Some(info) = info {
            info.params.insert(param.to_string(), value);
        }
    }

    /// Apply measured latencies. Returns `true` if any differed, which means the delay
    /// compensation of the running player is out of date and it should be swapped once more.
    pub(crate) fn update_latencies(&mut self, reports: &[LatencyReport]) -> bool {
        let mut changed = false;
        for report in reports {
            let info = match report.effect {
                None => self.instruments.get_mut(&report.track),
                Some(i) => self.effects.get_mut(&report.track).and_then(|c| c.get_mut(i)),
            };
            if let Some(info) = info {
                changed |= info.latency != report.latency;
                info.latency = report.latency;
            }
        }
        changed
    }
}

/// Stand-in for a live instance. Silent, and never processed in normal operation.
pub(crate) struct Handoff {
    descriptor: PluginDescriptor,
    latency: usize,
    sidechain: u8,
    placeholder: bool,
    known: HashMap<String, f32>,
    pending: Vec<(ParamId, f32)>,
}

impl Handoff {
    fn new(info: &InstanceInfo) -> Self {
        Handoff {
            descriptor: info.descriptor.clone(),
            latency: info.latency,
            sidechain: info.sidechain,
            placeholder: info.placeholder,
            known: info.params.clone(),
            pending: Vec::new(),
        }
    }
}

impl Plugin for Handoff {
    fn descriptor(&self) -> PluginDescriptor {
        self.descriptor.clone()
    }
    fn params(&self) -> Vec<ParamInfo> {
        Vec::new()
    }
    fn get_param(&self, id: &ParamId) -> Option<f32> {
        self.known.get(&id.0).copied()
    }
    fn set_param(&mut self, id: &ParamId, value: f32) {
        // Only real changes are queued: rewriting every parameter of a large plugin inside one
        // audio block would be the very glitch this mechanism exists to avoid.
        if self.known.get(&id.0) != Some(&value) {
            self.known.insert(id.0.clone(), value);
            self.pending.push((id.clone(), value));
        }
    }
    fn prepare(&mut self, _sample_rate: f64, _block_size: usize) {}
    fn reset(&mut self) {}
    fn process(&mut self, _: &ProcessContext, _: &mut [&mut [f32]], _: &[TimedMidiEvent]) {}
    fn save_state(&self) -> Vec<u8> {
        Vec::new()
    }
    fn load_state(&mut self, _state: &[u8]) -> Result<(), PluginError> {
        Ok(())
    }
    fn sidechain_channels(&self) -> u8 {
        self.sidechain
    }
    fn latency_samples(&self) -> usize {
        self.latency
    }
    fn is_placeholder(&self) -> bool {
        self.placeholder
    }
    fn is_handoff(&self) -> bool {
        true
    }
    fn handoff_params(&self) -> &[(ParamId, f32)] {
        &self.pending
    }
}
