//! Signals that travel from one track to another: "From", "To", monitoring and recording.

use std::sync::Arc;

use ai_daw_engine::bus::Engine;
use ai_daw_engine::capture::{CaptureCursor, CaptureKind};
use ai_daw_engine::command::Command;
use ai_daw_engine::event::Actor;
use ai_daw_engine::meter::MeterBank;
use ai_daw_engine::model::*;
use ai_daw_engine::player::Player;
use ai_daw_engine::registry::PluginRegistry;
use ai_daw_engine::schedule::ScheduledEvents;
use ai_daw_engine::transport::TransportCommand;
use ai_daw_plugin_api::*;

const RATE: f64 = 48_000.0;
/// Frames per beat at 120 BPM.
const BEAT: usize = 24_000;

/// Puts out the sum of the velocities of the notes it holds, exact to the sample.
struct Organ {
    held: [f32; 128],
}

/// Halves the signal and delays it by `delay` frames.
struct Half {
    delay: usize,
    line: std::collections::VecDeque<(f32, f32)>,
}

fn descriptor(id: &str, kind: PluginKind) -> PluginDescriptor {
    PluginDescriptor {
        id: id.into(),
        name: id.into(),
        kind,
        io: IoLayout { inputs: 2, outputs: 2 },
        capabilities: Default::default(),
    }
}

macro_rules! no_params {
    () => {
        fn params(&self) -> Vec<ParamInfo> {
            vec![]
        }
        fn get_param(&self, _: &ParamId) -> Option<f32> {
            None
        }
        fn set_param(&mut self, _: &ParamId, _: f32) {}
        fn prepare(&mut self, _: f64, _: usize) {}
        fn save_state(&self) -> Vec<u8> {
            vec![]
        }
        fn load_state(&mut self, _: &[u8]) -> Result<(), PluginError> {
            Ok(())
        }
    };
}

impl Plugin for Organ {
    fn descriptor(&self) -> PluginDescriptor {
        descriptor("organ", PluginKind::Instrument)
    }
    no_params!();
    fn reset(&mut self) {
        self.held = [0.0; 128];
    }
    fn process(&mut self, _: &ProcessContext, audio: &mut [&mut [f32]], events: &[TimedMidiEvent]) {
        assert!(events.windows(2).all(|e| e[0].frame <= e[1].frame), "events out of order");
        let mut events = events.iter().peekable();
        for i in 0..audio[0].len() {
            while let Some(e) = events.next_if(|e| e.frame as usize <= i) {
                match e.event {
                    MidiEvent::NoteOn { note, velocity } => {
                        self.held[note as usize] = f32::from(velocity) / 128.0
                    }
                    MidiEvent::NoteOff { note } => self.held[note as usize] = 0.0,
                    _ => {}
                }
            }
            let sum: f32 = self.held.iter().sum();
            audio[0][i] += sum;
            audio[1][i] += sum;
        }
    }
}

impl Plugin for Half {
    fn descriptor(&self) -> PluginDescriptor {
        descriptor(if self.delay == 0 { "half" } else { "late" }, PluginKind::Effect)
    }
    no_params!();
    fn reset(&mut self) {
        self.line.iter_mut().for_each(|x| *x = (0.0, 0.0));
    }
    fn latency_samples(&self) -> usize {
        self.delay
    }
    fn process(&mut self, _: &ProcessContext, audio: &mut [&mut [f32]], _: &[TimedMidiEvent]) {
        for i in 0..audio[0].len() {
            self.line.push_back((audio[0][i] * 0.5, audio[1][i] * 0.5));
            (audio[0][i], audio[1][i]) = self.line.pop_front().unwrap();
        }
    }
}

fn registry() -> PluginRegistry {
    let mut r = PluginRegistry::new();
    r.register("organ", |_, _| Box::new(Organ { held: [0.0; 128] }));
    for (id, delay) in [("half", 0), ("late", 100)] {
        r.register(id, move |_, _| {
            Box::new(Half { delay, line: std::iter::repeat_n((0.0, 0.0), delay).collect() })
        });
    }
    r
}

fn note(pitch: u8, start: f64, duration: f64, velocity: u8) -> Note {
    Note {
        id: u64::from(pitch) + 1,
        channel: None,
        pressure: None,
        pitch,
        start,
        duration,
        velocity,
        volume: 127,
        offset: 0.0,
        legato: false,
        expr: PitchExpression::NONE,
        lyric: None,
    }
}

fn track(id: u64, instrument: bool, notes: Vec<Note>) -> Track {
    let clip = Clip { id: ClipId(id), start: 0.0, length: 4.0, notes, audio: None };
    Track {
        id: TrackId(id),
        name: String::new(),
        instrument: instrument.then(|| PluginInstance::new("organ")),
        effects: vec![],
        clips: if clip.notes.is_empty() { vec![] } else { vec![clip] },
        mixer: Default::default(),
        sends: vec![],
        output: None,
        routing: Default::default(),
        automation: vec![],
        meta: None,
    }
}

fn project(tracks: Vec<Track>) -> Project {
    let mut p = Project::new("routing");
    p.transport.tempo = 120.0;
    p.tracks = tracks;
    p
}

fn from(id: u64, tap: TapPoint) -> TrackInput {
    TrackInput::Track { track: TrackId(id), tap }
}

fn to(id: u64, track_in: bool) -> Option<MidiOutput> {
    Some(MidiOutput { track: TrackId(id), track_in })
}

fn player(p: &Project) -> Player {
    Player::new(ScheduledEvents::from_project(p, RATE), &registry(), RATE, 512)
}

/// Left channel of the next `frames` frames, in uneven blocks.
fn run(player: &mut Player, frames: usize) -> Vec<f32> {
    let mut out = vec![0.0; frames * 2];
    let mut at = 0;
    for size in [512, 37, 256, 501].into_iter().cycle() {
        if at == frames {
            break;
        }
        let n = size.min(frames - at);
        player.process_block(&mut out[at * 2..(at + n) * 2], n);
        at += n;
    }
    out.chunks_exact(2).map(|f| f[0]).collect()
}

fn play(p: &Project, beats: usize) -> Vec<f32> {
    let mut player = player(p);
    player.apply_command(TransportCommand::Play);
    run(&mut player, beats * BEAT)
}

/// Level in the middle of a beat.
fn level(out: &[f32], beat: usize) -> f32 {
    out[beat * BEAT + BEAT / 2]
}

fn melody() -> Vec<Note> {
    vec![note(60, 0.0, 0.5, 64), note(62, 0.77, 0.61, 32), note(64, 2.1, 1.0, 96)]
}

#[test]
fn notes_sent_to_another_track_are_exactly_on_time() {
    let direct = play(&project(vec![track(1, true, melody())]), 4);
    for order in [[1, 2], [2, 1]] {
        let mut sender = track(1, false, melody());
        sender.routing.midi_to = to(2, false);
        let mut tracks = vec![sender, track(2, true, vec![])];
        tracks.sort_by_key(|t| order[t.id.0 as usize - 1]);
        assert_eq!(play(&project(tracks), 4), direct);
    }
    assert!(level(&direct, 2) > 0.7);
}

#[test]
fn several_tracks_play_one_instrument() {
    let mut a = track(1, false, vec![note(60, 0.0, 1.0, 32)]);
    let mut b = track(2, false, vec![note(64, 0.5, 1.0, 64)]);
    a.routing.midi_to = to(3, false);
    b.routing.midi_to = to(3, false);
    let mut p = project(vec![a, b, track(3, true, vec![note(67, 0.0, 2.0, 16)])]);
    let out = play(&p, 2);
    assert_eq!(out[BEAT * 3 / 4], (32.0 + 64.0 + 16.0) / 128.0);
    assert_eq!(out[BEAT * 5 / 4], (64.0 + 16.0) / 128.0);
    // The mute button of a sender silences only that sender, that of the instrument all of them.
    p.tracks[1].mixer.mute = true;
    assert_eq!(play(&p, 2)[BEAT * 3 / 4], (32.0 + 16.0) / 128.0);
    p.tracks[1].mixer.mute = false;
    p.tracks[2].mixer.mute = true;
    assert!(play(&p, 2).iter().all(|x| *x == 0.0));
    // Solo on a sender lets it through together with its instrument.
    p.tracks[2].mixer.mute = false;
    p.tracks[1].mixer.solo = true;
    assert_eq!(play(&p, 2)[BEAT * 3 / 4], (64.0 + 16.0) / 128.0);
}

#[test]
fn midi_from_another_track_follows_the_monitor_switch() {
    let mut p = project(vec![
        track(1, true, vec![note(60, 0.0, 1.0, 64)]),
        track(2, true, vec![]),
    ]);
    let layered = |p: &Project| level(&play(p, 1), 0);
    p.tracks[1].routing.input = from(1, TapPoint::PostFx);
    assert_eq!(layered(&p), 0.5, "Auto, not armed");
    p.tracks[1].routing.armed = true;
    assert_eq!(layered(&p), 1.0, "Auto, armed");
    p.tracks[1].routing.monitor = Some(Monitor::Off);
    assert_eq!(layered(&p), 0.5);
    p.tracks[1].routing.armed = false;
    p.tracks[1].routing.monitor = Some(Monitor::In);
    assert_eq!(layered(&p), 1.0);
    // Taps before the mixer ignore the mute button of the source.
    p.tracks[0].mixer.mute = true;
    assert_eq!(layered(&p), 0.5);
    p.tracks[1].routing.input = from(1, TapPoint::PostMixer);
    assert_eq!(layered(&p), 0.0);
}

#[test]
fn track_in_is_monitored_and_the_instrument_is_not() {
    let mut sender = track(1, false, vec![note(60, 0.0, 1.0, 64)]);
    sender.routing.midi_to = to(2, true);
    let mut p = project(vec![sender, track(2, true, vec![])]);
    assert_eq!(level(&play(&p, 1), 0), 0.0);
    p.tracks[1].routing.armed = true;
    assert_eq!(level(&play(&p, 1), 0), 0.5);
}

fn tapped(tap: TapPoint) -> Project {
    let mut source = track(1, true, vec![note(60, 0.0, 4.0, 64)]);
    source.effects = vec![PluginInstance::new("half")];
    source.mixer.gain_db = 20.0 * 0.25f32.log10();
    // Only the listener is heard.
    source.routing.sends_only = true;
    let mut listener = track(2, false, vec![]);
    listener.routing.kind = Some(TrackKind::Audio);
    listener.routing.input = from(1, tap);
    listener.routing.monitor = Some(Monitor::In);
    project(vec![source, listener])
}

#[test]
fn audio_is_tapped_where_asked() {
    for (tap, expected, muted) in [
        (TapPoint::PreFx, 0.5, 0.5),
        (TapPoint::PostFx, 0.25, 0.25),
        (TapPoint::PostMixer, 0.0625, 0.0),
    ] {
        let mut p = tapped(tap);
        let near = |p: &Project, want: f32| {
            let got = level(&play(p, 1), 0);
            assert!((got - want).abs() < 1e-4, "{tap:?}: {got} instead of {want}");
        };
        near(&p, expected);
        p.tracks[0].mixer.mute = true;
        near(&p, muted);
        // Solo on the listener: the source is out of the mix, but not out of reach.
        p.tracks[0].mixer.mute = false;
        p.tracks[1].mixer.solo = true;
        near(&p, muted);
        p.tracks[1].routing.monitor = None;
        near(&p, 0.0);
    }
}

#[test]
fn monitor_in_takes_the_place_of_the_clips() {
    let mut p = project(vec![
        track(1, true, vec![note(60, 0.0, 4.0, 64)]),
        track(2, true, vec![note(64, 0.0, 4.0, 16)]),
    ]);
    p.tracks[0].routing.sends_only = true;
    p.tracks[1].routing.input = from(1, TapPoint::PostFx);
    p.tracks[1].routing.armed = true;
    assert_eq!(level(&play(&p, 1), 0), 0.125, "Auto: the clip wins");
    p.tracks[1].routing.monitor = Some(Monitor::In);
    assert_eq!(level(&play(&p, 1), 0), 0.5);
}

#[test]
fn sends_only_leaves_the_main_output_but_reaches_the_sends() {
    let mut source = track(1, true, vec![note(60, 0.0, 4.0, 64)]);
    source.routing.sends_only = true;
    let mut p = project(vec![source, track(2, false, vec![])]);
    assert_eq!(level(&play(&p, 1), 0), 0.0);
    p.tracks[0].sends =
        vec![Send { target: TrackId(2), gain_db: 0.0, mode: SendMode::Post, mute: false }];
    assert_eq!(level(&play(&p, 1), 0), 0.5);
}

#[test]
fn no_note_hangs_when_a_connection_goes_away() {
    let mut sender = track(1, false, vec![note(60, 0.0, 4.0, 64)]);
    sender.routing.midi_to = to(2, false);
    let connected = project(vec![sender, track(2, true, vec![])]);
    let start = |p: &Project| {
        let mut player = player(p);
        player.apply_command(TransportCommand::Play);
        assert_eq!(run(&mut player, 5000)[4999], 0.5);
        player
    };
    // Muted.
    let mut a = start(&connected);
    a.apply_command(TransportCommand::SetTrackMix {
        track: TrackId(1),
        gain_db: 0.0,
        pan: 0.0,
        mute: true,
        solo: false,
    });
    assert_eq!(run(&mut a, 1000)[999], 0.0);
    // Unplugged while playing, and an unrelated edit, which must not disturb the note.
    for unplug in [true, false] {
        let mut edited = connected.clone();
        if unplug {
            edited.tracks[0].routing.midi_to = None;
        } else {
            edited.tracks.push(track(3, false, vec![]));
        }
        let mut old = start(&connected);
        let schedule = ScheduledEvents::from_project(&connected, RATE);
        let next = ScheduledEvents::from_project(&edited, RATE);
        let mut next = old.successor(&schedule, next, &registry(), 512);
        next.adopt(&mut old);
        let out = run(&mut next, 1000);
        let expected = if unplug { 0.0 } else { 0.5 };
        assert!(out.iter().all(|x| *x == expected), "unplugged: {unplug}");
    }
    // Loop wrap and jump: the note is started again, once.
    let mut c = start(&connected);
    c.wrap_to(0);
    assert_eq!(run(&mut c, 1000)[999], 0.5);
    c.apply_command(TransportCommand::Seek { frame: 5 * BEAT as u64 });
    assert_eq!(run(&mut c, 1000)[999], 0.0);
}

/// Record beat 1 and 2 of the last track's input, then return the start, the delay and the slot's data.
fn record(p: &Project, kind: CaptureKind) -> (u64, u64, Vec<f32>, Vec<(u64, u8, u8)>) {
    let meter = Arc::new(MeterBank::new());
    let mut player = player(p);
    player.set_meter(Arc::clone(&meter));
    let track = p.tracks.last().unwrap().id;
    let slot = meter.captures().open(track, kind).unwrap();
    run(&mut player, 1000);
    assert!(slot.start().is_none(), "nothing is recorded while the transport is stopped");
    player.apply_command(TransportCommand::Seek { frame: BEAT as u64 });
    player.apply_command(TransportCommand::Play);
    let mut cursor = CaptureCursor::default();
    let (mut audio, mut notes) = (vec![], vec![]);
    for _ in 0..8 {
        run(&mut player, BEAT / 4);
        slot.drain(&mut cursor, &mut audio, &mut notes);
    }
    let (start, latency) = slot.start().unwrap();
    slot.close();
    let left = audio.chunks_exact(2).map(|f| f[0]).collect();
    (start, latency, left, notes.iter().map(|n| (n.frame, n.note, n.velocity)).collect())
}

#[test]
fn another_track_is_recorded_to_the_sample() {
    let mut source = track(1, true, vec![note(60, 1.25, 0.5, 64)]);
    source.effects = vec![PluginInstance::new("late")];
    for (tap, expected) in [(TapPoint::PreFx, 0.5), (TapPoint::PostFx, 0.25)] {
        let mut listener = track(2, false, vec![]);
        listener.routing.kind = Some(TrackKind::Audio);
        listener.routing.input = from(1, tap);
        let (start, latency, audio, _) =
            record(&project(vec![source.clone(), listener]), CaptureKind::Audio);
        assert_eq!(start, BEAT as u64);
        assert_eq!(audio.len(), 2 * BEAT);
        let onset = audio.iter().position(|x| *x != 0.0).unwrap();
        assert_eq!(onset as u64 - latency, BEAT as u64 / 4, "{tap:?}");
        assert_eq!(audio[onset], expected);
    }
}

#[test]
fn resampling_takes_the_main_output_without_the_recording_track() {
    let own = track(2, false, vec![]);
    let mut p = project(vec![track(1, true, vec![note(60, 1.25, 0.5, 64)]), own]);
    p.master.gain_db = 20.0 * 0.5f32.log10();
    p.tracks[1].routing.kind = Some(TrackKind::Audio);
    p.tracks[1].routing.input = TrackInput::Resampling;
    let (_, _, audio, _) = record(&p, CaptureKind::Resampling);
    let onset = audio.iter().position(|x| *x != 0.0).unwrap();
    assert_eq!(onset, BEAT / 4);
    assert!((audio[onset] - 0.25).abs() < 1e-4);
}

#[test]
fn notes_from_another_track_are_recorded_to_the_sample() {
    let mut p = project(vec![
        track(1, true, vec![note(60, 1.25, 0.5, 64)]),
        // Its own clip is silent meanwhile.
        track(2, true, vec![note(70, 0.0, 4.0, 1)]),
    ]);
    p.tracks[1].routing.input = from(1, TapPoint::PostFx);
    let (start, _, _, notes) = record(&p, CaptureKind::Midi);
    assert_eq!(start, BEAT as u64);
    let quarter = BEAT as u64 / 4;
    assert_eq!(notes, [(quarter, 60, 64), (3 * quarter, 60, 0)]);
}

#[test]
fn delay_compensation_covers_tapped_tracks() {
    // The listener gets the signal 100 frames late, so a parallel track has to wait for it.
    let mut p = tapped(TapPoint::PostFx);
    p.tracks[0].effects = vec![PluginInstance::new("late")];
    p.tracks.push(track(3, true, vec![note(60, 0.0, 1.0, 32)]));
    let out = play(&p, 1);
    let onset = out.iter().position(|x| *x != 0.0).unwrap();
    assert_eq!(onset, 100);
    assert_eq!(out[onset], 0.5);
}

#[test]
fn loops_are_refused_and_a_removed_track_is_forgotten() {
    let mut engine = Engine::from_project(project(vec![
        track(1, true, vec![]),
        track(2, false, vec![]),
        track(3, true, vec![]),
    ]));
    let mut set = |track: u64, routing: TrackRouting| {
        let command = Command::SetTrackRouting { track: TrackId(track), routing };
        !engine.execute(command, Actor::Human).is_empty()
    };
    let listen = |id| TrackRouting { input: from(id, TapPoint::PostFx), ..Default::default() };
    assert!(set(2, listen(1)));
    assert!(set(3, listen(2)));
    assert!(!set(1, listen(3)), "a loop");
    assert!(!set(1, listen(1)), "itself");
    assert!(!set(1, listen(9)), "no such track");
    assert!(!set(1, TrackRouting { midi_to: to(1, true), ..Default::default() }));
    // Replacing a connection by its opposite is not a loop.
    assert!(set(3, TrackRouting::default()));
    assert!(set(1, listen(3)));

    engine.execute(Command::RemoveTrack(TrackId(1)), Actor::Human);
    let routing = |e: &Engine| e.project().track(TrackId(2)).unwrap().routing;
    assert!(routing(&engine).is_default());
    engine.undo();
    assert_eq!(routing(&engine), listen(1));
}
