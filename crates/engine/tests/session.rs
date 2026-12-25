//! Session View: launched clips must land on the grid to the sample, and stay there.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use ai_daw_engine::audio::DecodedAudio;
use ai_daw_engine::meter::MeterBank;
use ai_daw_engine::model::{
    AudioSource, Clip, ClipId, LaunchQuantize, Note, PitchExpression, PluginInstance, Project, Slot,
    Track, TrackId,
};
use ai_daw_engine::player::Player;
use ai_daw_engine::registry::PluginRegistry;
use ai_daw_engine::schedule::ScheduledEvents;
use ai_daw_engine::transport::TransportCommand;
use ai_daw_plugin_api::*;

const RATE: f64 = 48_000.0;
/// Deliberately irregular, so that beats rarely fall on a block edge.
const BLOCKS: [usize; 5] = [512, 480, 128, 333, 1];

type Log = Arc<Mutex<Vec<(i64, MidiEvent)>>>;

/// Writes down every note it receives, with its absolute frame.
struct Recorder(Log);

impl Plugin for Recorder {
    fn descriptor(&self) -> PluginDescriptor {
        PluginDescriptor {
            id: "recorder".into(),
            name: "recorder".into(),
            kind: PluginKind::Instrument,
            io: IoLayout { inputs: 0, outputs: 2 },
            capabilities: PluginCapabilities::default(),
        }
    }
    fn params(&self) -> Vec<ParamInfo> {
        vec![]
    }
    fn get_param(&self, _: &ParamId) -> Option<f32> {
        None
    }
    fn set_param(&mut self, _: &ParamId, _: f32) {}
    fn prepare(&mut self, _: f64, _: usize) {}
    fn reset(&mut self) {}
    fn process(&mut self, ctx: &ProcessContext, _: &mut [&mut [f32]], events: &[TimedMidiEvent]) {
        let mut log = self.0.lock().unwrap();
        let mut last = 0;
        for e in events {
            assert!(e.frame >= last && (e.frame as usize) < ctx.block_size, "events out of order");
            last = e.frame;
            if matches!(e.event, MidiEvent::NoteOn { .. } | MidiEvent::NoteOff { .. }) {
                log.push((ctx.sample_position + i64::from(e.frame), e.event));
            }
        }
    }
    fn save_state(&self) -> Vec<u8> {
        vec![]
    }
    fn load_state(&mut self, _: &[u8]) -> Result<(), PluginError> {
        Ok(())
    }
}

fn note(id: u64, pitch: u8, start: f64, duration: f64) -> Note {
    Note {
        id,
        channel: None,
        pressure: None,
        pitch,
        start,
        duration,
        velocity: 100,
        volume: 127,
        offset: 0.0,
        legato: false,
        expr: PitchExpression::NONE,
        lyric: None,
    }
}

fn slot(track: u64, scene: usize, id: u64, length: f64, notes: Vec<Note>) -> Slot {
    Slot {
        track: TrackId(track),
        scene,
        clip: Clip { id: ClipId(id), start: 0.0, length, notes, audio: None },
        name: String::new(),
        looped: true,
    }
}

fn project(tempo: f64, slots: Vec<Slot>) -> Project {
    let mut p = Project::new("session");
    p.transport.tempo = tempo;
    for id in 1..=2 {
        p.tracks.push(Track {
            meta: None,
            output: None,
            routing: Default::default(),
            id: TrackId(id),
            name: format!("T{id}"),
            instrument: Some(PluginInstance::new("recorder")),
            effects: vec![],
            clips: vec![],
            mixer: Default::default(),
            sends: vec![],
            automation: vec![],
        });
    }
    p.session.slots = slots;
    p
}

struct Rig {
    player: Player,
    registry: PluginRegistry,
    schedule: ScheduledEvents,
    logs: [Log; 2],
    meter: Arc<MeterBank>,
    block: usize,
}

impl Rig {
    fn new(p: &Project) -> Self {
        let logs: [Log; 2] = Default::default();
        let mut registry = PluginRegistry::new();
        let shared = logs.clone();
        registry.register("recorder", move |track, _| {
            Box::new(Recorder(Arc::clone(&shared[track.0 as usize - 1])))
        });
        let schedule = ScheduledEvents::from_project(p, RATE);
        let mut player = Player::new(schedule.clone(), &registry, RATE, 512);
        let meter = Arc::new(MeterBank::new());
        player.set_meter(Arc::clone(&meter));
        Rig { player, registry, schedule, logs, meter, block: 0 }
    }

    fn launch(&mut self, items: &[(u64, Option<u64>)], quantize: LaunchQuantize) {
        for (track, clip) in items {
            let (track, clip) = (TrackId(*track), clip.map(ClipId));
            self.player.apply_command(TransportCommand::LaunchStage { track, clip });
        }
        self.player.apply_command(TransportCommand::LaunchCommit { quantize });
    }

    fn run_to(&mut self, frame: u64) {
        let mut out = vec![0.0; 1024];
        while self.player.position_frames() < frame {
            let n = BLOCKS[self.block % BLOCKS.len()]
                .min((frame - self.player.position_frames()) as usize);
            self.block += 1;
            self.player.process_block(&mut out[..n * 2], n);
        }
    }

    fn edit(&mut self, p: &Project) {
        let next = ScheduledEvents::from_project(p, RATE);
        let mut player = self.player.successor(&self.schedule, next.clone(), &self.registry, 512);
        player.set_meter(Arc::clone(&self.meter));
        player.adopt(&mut self.player);
        self.player = player;
        self.schedule = next;
    }

    fn ons(&self, track: usize) -> Vec<(i64, u8)> {
        let log = self.logs[track - 1].lock().unwrap();
        log.iter()
            .filter_map(|(at, e)| match e {
                MidiEvent::NoteOn { note, .. } => Some((*at, *note)),
                _ => None,
            })
            .collect()
    }

    /// Every note that was started has been ended exactly once, apart from `sounding`.
    fn assert_balanced(&self, track: usize, sounding: usize) {
        let mut open = HashMap::new();
        for (at, e) in self.logs[track - 1].lock().unwrap().iter() {
            match e {
                MidiEvent::NoteOn { note, .. } => {
                    assert!(open.insert(*note, *at).is_none(), "note {note} started twice at {at}");
                }
                MidiEvent::NoteOff { note } => {
                    open.remove(note);
                }
                _ => {}
            }
        }
        assert_eq!(open.len(), sounding, "{open:?}");
    }
}

fn frame(beat: f64, tempo: f64) -> i64 {
    (beat * 60.0 / tempo * RATE).round() as i64
}

#[test]
fn a_loop_stays_on_the_sample_for_thousands_of_passes() {
    let tempo = 127.3;
    let p = project(
        tempo,
        vec![slot(1, 0, 10, 0.5, vec![note(1, 60, 0.0, 0.25), note(2, 62, 0.25, 0.25)])],
    );
    let mut rig = Rig::new(&p);
    rig.launch(&[(1, Some(10))], LaunchQuantize::Bars(1));
    rig.run_to(frame(1000.0, tempo) as u64);
    let ons = rig.ons(1);
    assert_eq!(ons.len(), 4000);
    for (i, (at, pitch)) in ons.iter().enumerate() {
        assert_eq!(*at, frame(i as f64 * 0.25, tempo), "event {i}");
        assert_eq!(*pitch, if i % 2 == 0 { 60 } else { 62 });
    }
    rig.assert_balanced(1, 1);
}

#[test]
fn a_scene_starts_together_on_the_next_bar() {
    let p = project(
        120.0,
        vec![
            slot(1, 0, 10, 4.0, vec![note(1, 60, 0.0, 1.0)]),
            slot(2, 0, 20, 3.0, vec![note(1, 40, 0.0, 1.0)]),
            slot(1, 1, 11, 4.0, vec![note(1, 72, 0.0, 1.0)]),
        ],
    );
    let mut rig = Rig::new(&p);
    rig.launch(&[(1, Some(10)), (2, Some(20))], LaunchQuantize::Bars(1));
    assert!(rig.player.is_playing(), "launching starts the transport");
    rig.run_to(30_000);
    // Beat 1.25: the second scene waits for bar 2 and stops the track it has no clip for.
    rig.launch(&[(1, Some(11)), (2, None)], LaunchQuantize::Bars(1));
    rig.run_to(30_100);
    assert_eq!(rig.meter.read_launch(0).queued, Some(11));
    assert!(rig.meter.read_launch(1).stop_queued);
    rig.run_to(frame(8.0, 120.0) as u64);
    assert_eq!(rig.ons(1), vec![(0, 60), (frame(4.0, 120.0), 72)]);
    assert_eq!(rig.ons(2), vec![(0, 40), (frame(3.0, 120.0), 40)]);
    rig.assert_balanced(1, 0);
    rig.assert_balanced(2, 0);
    let two = rig.meter.read_launch(1);
    assert!(two.engaged && two.playing.is_none());
}

#[test]
fn the_grid_follows_the_chosen_step() {
    let p = project(120.0, vec![slot(1, 0, 10, 4.0, vec![note(1, 60, 0.0, 1.0)])]);
    for (quantize, beat) in [
        (LaunchQuantize::Beats(0.25), 1.5),
        (LaunchQuantize::Beats(1.0), 2.0),
        (LaunchQuantize::Bars(1), 4.0),
        (LaunchQuantize::Bars(4), 16.0),
    ] {
        let mut rig = Rig::new(&p);
        rig.player.apply_command(TransportCommand::Play);
        rig.run_to(frame(1.3, 120.0) as u64);
        rig.launch(&[(1, Some(10))], quantize);
        rig.run_to(frame(17.0, 120.0) as u64);
        assert_eq!(rig.ons(1)[0].0, frame(beat, 120.0), "{quantize:?}");
    }
    let mut rig = Rig::new(&p);
    rig.player.apply_command(TransportCommand::Play);
    rig.run_to(12_345);
    rig.launch(&[(1, Some(10))], LaunchQuantize::None);
    rig.run_to(20_000);
    assert_eq!(rig.ons(1)[0].0, 12_345);
}

#[test]
fn launched_clips_replace_the_arrangement_until_it_is_brought_back() {
    let mut p = project(120.0, vec![slot(1, 0, 10, 4.0, vec![note(1, 72, 0.0, 1.0)])]);
    let notes = (0..16).map(|i| note(i + 1, 50, i as f64, 0.9)).collect();
    p.tracks[0].clips.push(Clip { id: ClipId(1), start: 0.0, length: 16.0, notes, audio: None });
    let mut rig = Rig::new(&p);
    rig.player.apply_command(TransportCommand::Play);
    rig.run_to(frame(3.5, 120.0) as u64);
    rig.launch(&[(1, Some(10))], LaunchQuantize::Bars(1));
    rig.run_to(frame(9.5, 120.0) as u64);
    rig.player.apply_command(TransportCommand::BackToArrangement { track: None });
    rig.run_to(frame(11.5, 120.0) as u64);
    let beats: Vec<(i64, u8)> = rig.ons(1).iter().map(|(at, n)| (*at / 24_000, *n)).collect();
    // The arrangement note under the playhead starts right away when it comes back.
    assert_eq!(
        beats,
        vec![(0, 50), (1, 50), (2, 50), (3, 50), (4, 72), (8, 72), (9, 50), (10, 50), (11, 50)]
    );
    rig.assert_balanced(1, 1);
    assert!(!rig.meter.read_launch(0).engaged);
}

#[test]
fn edits_and_tempo_changes_do_not_disturb_a_playing_clip() {
    let mut p = project(
        120.0,
        vec![slot(1, 0, 10, 1.0, (0..4).map(|i| note(i + 1, 60, i as f64 * 0.25, 0.2)).collect())],
    );
    let mut rig = Rig::new(&p);
    rig.launch(&[(1, Some(10))], LaunchQuantize::Bars(1));
    for i in 0..50u64 {
        rig.run_to((i + 1) * 1_777);
        p.session.set_slot(TrackId(2), i as usize, Some(slot(2, i as usize, 100 + i, 4.0, vec![])));
        rig.edit(&p);
    }
    rig.run_to(120_000);
    let expected: Vec<(i64, u8)> = (0..20).map(|i| (i * 6_000, 60)).collect();
    assert_eq!(rig.ons(1), expected);

    // Five beats in, twice as fast: the song stays on the beat, which now sits at another frame.
    p.transport.tempo = 240.0;
    rig.edit(&p);
    assert_eq!(rig.player.position_frames(), 60_000);
    rig.run_to(60_000 + 12_000);
    let later: Vec<i64> = rig.ons(1)[20..].iter().map(|(at, _)| *at).collect();
    assert_eq!(later, vec![60_000, 63_000, 66_000, 69_000]);
    rig.assert_balanced(1, 0);
}

#[test]
fn a_clip_plays_on_across_the_arrangement_loop() {
    let p = project(120.0, vec![slot(1, 0, 10, 3.0, vec![note(1, 60, 0.0, 1.0)])]);
    let mut rig = Rig::new(&p);
    rig.launch(&[(1, Some(10))], LaunchQuantize::Bars(1));
    // The song loops every four beats, the clip every three.
    rig.run_to(96_000);
    rig.player.wrap_to(0);
    rig.run_to(96_000);
    assert_eq!(
        rig.ons(1).iter().map(|(at, _)| *at).collect::<Vec<_>>(),
        vec![0, 72_000, 48_000],
        "third pass is due six beats in, two beats after the jump"
    );
    rig.assert_balanced(1, 0);
}

#[test]
fn a_one_shot_clip_ends_and_stop_rewinds() {
    let mut one = slot(1, 0, 10, 1.0, vec![note(1, 60, 0.0, 1.0)]);
    one.looped = false;
    let p = project(120.0, vec![one, slot(2, 0, 20, 4.0, vec![note(1, 61, 0.0, 1.0)])]);
    let mut rig = Rig::new(&p);
    rig.launch(&[(1, Some(10)), (2, Some(20))], LaunchQuantize::None);
    rig.run_to(60_000);
    assert_eq!(rig.ons(1).len(), 1);
    assert_eq!(rig.meter.read_launch(0).playing, None);
    rig.assert_balanced(1, 0);
    rig.player.apply_command(TransportCommand::Stop);
    rig.player.apply_command(TransportCommand::Play);
    rig.run_to(1_000);
    assert_eq!(rig.ons(2), vec![(0, 61), (0, 61)], "the launched clip starts over");
}

fn audio_project(warp_bpm: Option<f64>, tempo: f64) -> (Project, HashMap<String, Arc<DecodedAudio>>) {
    let mut s = slot(1, 0, 10, 1.0, vec![]);
    s.clip.audio = Some(AudioSource {
        path: "ramp".into(),
        offset_frames: 0,
        frames: None,
        rate: 1.0,
        pitch_semitones: 0.0,
        warp_bpm,
        ..Default::default()
    });
    // One beat at 120 BPM whose samples count upwards.
    let samples: Vec<f32> = (0..24_000).map(|i| i as f32 / 24_000.0).collect();
    let audio = DecodedAudio { samples: samples.into(), channels: 1, sample_rate: RATE };
    (project(tempo, vec![s]), HashMap::from([("ramp".to_string(), Arc::new(audio))]))
}

#[test]
fn an_audio_loop_repeats_without_a_gap() {
    let (p, assets) = audio_project(None, 120.0);
    let schedule = ScheduledEvents::from_project_with_assets(&p, RATE, &assets);
    let mut player = Player::new(schedule, &PluginRegistry::new(), RATE, 512);
    let track = TrackId(1);
    player.apply_command(TransportCommand::LaunchStage { track, clip: Some(ClipId(10)) });
    player.apply_command(TransportCommand::LaunchCommit { quantize: LaunchQuantize::None });
    let mut heard = Vec::new();
    let mut out = vec![0.0; 1024];
    while heard.len() < 24_000 * 5 {
        player.process_block(&mut out, 512);
        heard.extend(out.chunks_exact(2).map(|f| f[0]));
    }
    // Past the fade-in every sample is the material's own, including across the loop point.
    for (i, v) in heard.iter().enumerate().skip(200) {
        let expected = (i % 24_000) as f32 / 24_000.0;
        assert!((v - expected).abs() < 1e-3, "frame {i}: {v} instead of {expected}");
    }
}

#[test]
fn a_warped_clip_follows_the_tempo() {
    let (p, assets) = audio_project(Some(120.0), 90.0);
    let schedule = ScheduledEvents::from_project_with_assets(&p, RATE, &assets);
    let clip = schedule.tracks[0].launch_clips[0].audio.as_ref().unwrap();
    assert!((clip.reading.curve.constant_slope().unwrap() - 0.75).abs() < 1e-9);
}
