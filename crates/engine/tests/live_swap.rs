//! Editing while playing must not disturb what is already sounding.
#![cfg(feature = "realtime")]

use std::sync::Arc;
use std::time::Duration;

use ai_daw_engine::model::{Clip, ClipId, Note, PitchExpression, PluginInstance, Project, Track, TrackId};
use ai_daw_engine::player::ReusableInstances;
use ai_daw_engine::realtime::{AudioHost, RealtimeOptions, SharedStatus, SharedTransport};
use ai_daw_engine::registry::PluginRegistry;
use ai_daw_engine::schedule::ScheduledEvents;
use ai_daw_engine::scope::ScopeBuffer;
use ai_daw_engine::transport::TransportCommand;

const RATE: f64 = 48_000.0;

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

fn plugin(id: &str) -> PluginInstance {
    PluginInstance::new(id)
}

fn project(notes: Vec<Note>) -> Project {
    let mut p = Project::new("swap");
    p.tracks.push(Track {
        meta: None,
        output: None,
        routing: Default::default(),
        id: TrackId(1),
        name: "Lead".into(),
        instrument: Some(plugin("builtin.synth")),
        effects: vec![],
        clips: vec![Clip { id: ClipId(1), start: 0.0, length: 64.0, notes, audio: None }],
        mixer: Default::default(),
        sends: vec![],
        automation: vec![],
    });
    p
}

struct Rig {
    host: AudioHost,
    registry: PluginRegistry,
    scope: Arc<ScopeBuffer>,
    status: Arc<SharedStatus>,
}

fn rig(project: &Project) -> Rig {
    let registry = PluginRegistry::with_builtins();
    let scope = Arc::new(ScopeBuffer::new(8192));
    let status = Arc::new(SharedStatus::new());
    let host = AudioHost::start_virtual(
        ScheduledEvents::from_project(project, RATE),
        &registry,
        RealtimeOptions {
            max_block: 256,
            buffer_frames: 512,
            command_capacity: 64,
            scope: Arc::clone(&scope),
            status: Arc::clone(&status),
            meter: None,
            tap: None,
        },
        SharedTransport::new(),
        ReusableInstances::default(),
        48_000,
        2,
        256,
    )
    .expect("virtual host");
    Rig { host, registry, scope, status }
}

impl Rig {
    fn wait(&self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
    fn swap(&mut self, project: &Project) {
        let schedule = ScheduledEvents::from_project(project, RATE);
        assert!(self.host.swap(schedule, &self.registry), "swap refused");
    }
}

#[test]
fn editing_keeps_the_stream_and_the_playhead_running() {
    let mut p = project(vec![note(1, 60, 0.0, 32.0)]);
    let mut rig = rig(&p);
    rig.host.play();
    rig.wait(60);
    let mut last = rig.host.position_frames();
    let beats = rig.status.heartbeats();
    for i in 0..40 {
        p.tracks[0].clips[0].notes.push(note(2 + i, 64, 16.0 + i as f64 * 0.25, 0.25));
        rig.swap(&p);
        rig.wait(8);
        let now = rig.host.position_frames();
        assert!(now >= last, "playhead went backwards: {last} -> {now}");
        assert!(rig.host.is_playing());
        last = now;
    }
    assert!(rig.status.heartbeats() > beats + 20, "callback stopped");
    assert!(!rig.status.dead());
}

#[test]
fn a_swap_with_no_changes_is_inaudible() {
    // Two identical rigs, one of them swapped repeatedly: the audio must match sample for sample.
    use ai_daw_engine::player::Player;
    let p = project(vec![note(1, 60, 0.0, 32.0), note(2, 67, 0.5, 8.0)]);
    let registry = PluginRegistry::with_builtins();
    let mut plain = Player::new(ScheduledEvents::from_project(&p, RATE), &registry, RATE, 256);
    let mut swapped = Player::new(ScheduledEvents::from_project(&p, RATE), &registry, RATE, 256);
    plain.apply_command(TransportCommand::Play);
    swapped.apply_command(TransportCommand::Play);
    let (mut a, mut b) = (vec![0.0f32; 512], vec![0.0f32; 512]);
    let mut loudest = 0.0f32;
    for block in 0..400 {
        if block % 7 == 3 {
            let schedule = ScheduledEvents::from_project(&p, RATE);
            let mut next = swapped.successor(&schedule, schedule.clone(), &registry, 256);
            next.adopt(&mut swapped);
            swapped = next;
        }
        plain.process_block(&mut a, 256);
        swapped.process_block(&mut b, 256);
        assert_eq!(a, b, "block {block} differs after a swap");
        loudest = a.iter().fold(loudest, |m, s| m.max(s.abs()));
    }
    assert!(loudest > 0.01, "the test must compare real sound");
}

#[test]
fn deleting_a_sounding_note_stops_it() {
    let mut p = project(vec![note(1, 60, 0.0, 60.0)]);
    let mut rig = rig(&p);
    rig.host.play();
    rig.wait(120);
    p.tracks[0].clips[0].notes.clear();
    rig.swap(&p);
    rig.wait(1500);
    let mut out = vec![0.0f32; 4096];
    rig.scope.read_last(&mut out);
    let peak = out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    assert!(peak < 1e-3, "note still sounding after it was deleted: {peak}");
}
