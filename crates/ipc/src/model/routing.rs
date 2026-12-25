//! Where a track gets its signal from and where it sends it: the "In/Out" section.

use serde::{Deserialize, Serialize};

use super::{Project, Track, TrackId};

/// What flows into a track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    Audio,
    Midi,
}

/// Where along a track's signal path another track listens in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TapPoint {
    /// Before the devices. Not affected by the mute button or the fader.
    PreFx,
    /// After the devices, before the mixer.
    #[default]
    PostFx,
    /// What leaves the track's mixer strip.
    PostMixer,
}

/// "Audio From" / "MIDI From".
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "from")]
pub enum TrackInput {
    /// The audio interface, or all MIDI inputs.
    #[default]
    External,
    /// No input.
    None,
    /// The main output. Only for recording.
    Resampling,
    /// Another track.
    Track {
        track: TrackId,
        #[serde(default)]
        tap: TapPoint,
    },
}

/// When the input of a track is heard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Monitor {
    /// Always. The clips of the track are silent.
    In,
    /// While the track is armed and not playing a clip.
    Auto,
    /// Never.
    Off,
}

/// "MIDI To".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MidiOutput {
    pub track: TrackId,
    /// Go through the input of the target, where it can be monitored and recorded, instead of
    /// straight to its instrument.
    #[serde(default, skip_serializing_if = "is_false")]
    pub track_in: bool,
}

/// The routing of a track. The target of its audio output is [`Track::output`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackRouting {
    /// Set by the user; `None` lets the content decide (see [`Project::track_kind`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<TrackKind>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub input: TrackInput,
    /// `None` is the default: Off for audio, Auto for MIDI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor: Option<Monitor>,
    /// Armed for recording.
    #[serde(default, skip_serializing_if = "is_false")]
    pub armed: bool,
    /// Where a track without an instrument sends its notes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_to: Option<MidiOutput>,
    /// The audio output goes nowhere except to the sends.
    #[serde(default, skip_serializing_if = "is_false")]
    pub sends_only: bool,
}

impl TrackRouting {
    pub fn is_default(&self) -> bool {
        is_default(self)
    }

    /// Drop references to `track`.
    pub fn forget(&mut self, track: TrackId) {
        if matches!(self.input, TrackInput::Track { track: from, .. } if from == track) {
            self.input = TrackInput::External;
        }
        if self.midi_to.is_some_and(|to| to.track == track) {
            self.midi_to = None;
        }
    }
}

fn is_false(value: &bool) -> bool {
    !value
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

impl Track {
    /// Where this track sends its notes. A track with an instrument plays them itself.
    pub fn midi_output(&self) -> Option<MidiOutput> {
        self.routing
            .midi_to
            .filter(|to| to.track != self.id && self.instrument.is_none())
    }

    /// The track this one listens to.
    pub fn input_track(&self) -> Option<(TrackId, TapPoint)> {
        match self.routing.input {
            TrackInput::Track { track, tap } if track != self.id => Some((track, tap)),
            _ => None,
        }
    }
}

impl Project {
    /// Whether a track takes audio or MIDI.
    pub fn track_kind(&self, track: &Track) -> TrackKind {
        if track.instrument.is_some() {
            return TrackKind::Midi;
        }
        if let Some(kind) = track.routing.kind {
            return kind;
        }
        let slots = self.session.slots.iter().filter(|s| s.track == track.id).map(|s| &s.clip);
        let mut clips = track.clips.iter().chain(slots).peekable();
        if clips.peek().is_some() {
            return if clips.any(|c| c.audio.is_some()) { TrackKind::Audio } else { TrackKind::Midi };
        }
        let is_bus = !track.effects.is_empty()
            || self.tracks.iter().any(|t| {
                t.output == Some(track.id) || t.sends.iter().any(|s| s.target == track.id)
            });
        if is_bus { TrackKind::Audio } else { TrackKind::Midi }
    }

    /// The monitor setting in force.
    pub fn track_monitor(&self, track: &Track) -> Monitor {
        track.routing.monitor.unwrap_or(match self.track_kind(track) {
            TrackKind::Audio => Monitor::Off,
            TrackKind::Midi => Monitor::Auto,
        })
    }

    /// Whether sending the signal of `from` to `to` would make a loop.
    pub fn routes_loop(&self, from: TrackId, to: TrackId) -> bool {
        let mut stack = vec![to];
        let mut seen = std::collections::HashSet::new();
        while let Some(current) = stack.pop() {
            if current == from {
                return true;
            }
            if !seen.insert(current) {
                continue;
            }
            if let Some(track) = self.track(current) {
                stack.extend(track.output);
                stack.extend(track.sends.iter().map(|s| s.target));
                stack.extend(track.midi_output().map(|to| to.track));
            }
            let listeners = self.tracks.iter();
            stack.extend(
                listeners.filter(|t| t.input_track().is_some_and(|(src, _)| src == current)).map(|t| t.id),
            );
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: u64) -> Track {
        Track {
            id: TrackId(id),
            name: String::new(),
            instrument: None,
            effects: vec![],
            clips: vec![],
            mixer: Default::default(),
            sends: vec![],
            output: None,
            routing: Default::default(),
            automation: vec![],
            meta: None,
        }
    }

    #[test]
    fn untouched_routing_leaves_no_trace_in_the_file() {
        let json = serde_json::to_string(&track(1)).unwrap();
        assert!(!json.contains("routing"), "{json}");
    }

    #[test]
    fn routing_survives_a_round_trip() {
        let mut t = track(1);
        t.routing = TrackRouting {
            kind: Some(TrackKind::Audio),
            input: TrackInput::Track { track: TrackId(2), tap: TapPoint::PreFx },
            monitor: Some(Monitor::In),
            armed: true,
            midi_to: Some(MidiOutput { track: TrackId(3), track_in: true }),
            sends_only: true,
        };
        let json = serde_json::to_string(&t).unwrap();
        assert_eq!(serde_json::from_str::<Track>(&json).unwrap(), t);
    }

    #[test]
    fn loops_are_found_through_every_kind_of_connection() {
        let mut project = Project::new("");
        project.tracks = (1..=4).map(track).collect();
        // 4 feeds 3, which plays 2, which 1 listens to.
        project.tracks[0].routing.input =
            TrackInput::Track { track: TrackId(2), tap: TapPoint::PostFx };
        project.tracks[2].routing.midi_to = Some(MidiOutput { track: TrackId(2), track_in: false });
        project.tracks[3].output = Some(TrackId(3));
        assert!(project.routes_loop(TrackId(1), TrackId(4)));
        assert!(project.routes_loop(TrackId(1), TrackId(1)));
        assert!(!project.routes_loop(TrackId(4), TrackId(1)));
    }
}
