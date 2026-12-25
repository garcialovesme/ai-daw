//! Launching clips, looping and taking over an edited project must not allocate on the audio
//! thread. One test per file: the counting allocator covers the whole test binary.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use ai_daw_engine::model::{
    Clip, ClipId, LaunchQuantize, MidiOutput, Monitor, Note, PitchExpression, PluginInstance,
    Project, Slot, TapPoint, Track, TrackId, TrackInput, TrackRouting,
};
use ai_daw_engine::player::Player;
use ai_daw_engine::registry::PluginRegistry;
use ai_daw_engine::schedule::ScheduledEvents;
use ai_daw_engine::transport::TransportCommand;

/// 统计分配的全局分配器（仅本测试二进制生效）。
struct CountingAllocator;

/// 自上次 `store(0)` 以来的分配次数（含 alloc / alloc_zeroed / realloc）。
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

fn clip(id: u64, length: f64) -> Clip {
    let notes = (0..8)
        .map(|i| Note {
            id: i + 1,
            channel: None,
            pressure: None,
            pitch: 60 + i as u8,
            start: i as f64 * length / 8.0,
            duration: length / 4.0,
            velocity: 100,
            volume: 127,
            offset: 0.0,
            legato: false,
            expr: PitchExpression::NONE,
            lyric: None,
        })
        .collect();
    Clip { id: ClipId(id), start: 0.0, length, notes, audio: None }
}

fn project() -> Project {
    let mut p = Project::new("safety");
    for id in 1..=3 {
        p.tracks.push(Track {
            meta: None,
            output: None,
            routing: Default::default(),
            id: TrackId(id),
            name: String::new(),
            instrument: Some(PluginInstance::new("builtin.synth")),
            effects: vec![PluginInstance::new("builtin.reverb")],
            clips: vec![clip(id, 16.0)],
            mixer: Default::default(),
            sends: vec![],
            automation: vec![],
        });
        for scene in 0..2 {
            p.session.slots.push(Slot {
                track: TrackId(id),
                scene,
                clip: clip(10 * id + scene as u64, if scene == 0 { 0.25 } else { 1.0 }),
                name: String::new(),
                looped: true,
            });
        }
    }
    // Notes from another track, and audio tapped from another track.
    let mut player = Track { id: TrackId(4), instrument: None, ..p.tracks[0].clone() };
    player.routing.midi_to = Some(MidiOutput { track: TrackId(1), track_in: false });
    p.tracks.push(player);
    let mut listener = Track { id: TrackId(5), instrument: None, clips: vec![], ..p.tracks[0].clone() };
    listener.routing = TrackRouting {
        input: TrackInput::Track { track: TrackId(2), tap: TapPoint::PreFx },
        monitor: Some(Monitor::In),
        ..Default::default()
    };
    p.tracks.push(listener);
    p
}

#[test]
fn launching_and_adopting_do_not_allocate() {
    let registry = PluginRegistry::with_builtins();
    let schedule = ScheduledEvents::from_project(&project(), 48_000.0);
    let mut player = Player::new(schedule.clone(), &registry, 48_000.0, 512);
    let mut edited = project();
    edited.session.slots[0].clip.notes.pop();
    edited.transport.tempo = 133.0;
    let next = ScheduledEvents::from_project(&edited, 48_000.0);
    let mut next = player.successor(&schedule, next, &registry, 512);
    let mut out = vec![0.0f32; 1024];
    let launch = |player: &mut Player, scene: Option<u64>| {
        for id in 1..=3 {
            let clip = scene.map(|s| ClipId(10 * id + s));
            player.apply_command(TransportCommand::LaunchStage { track: TrackId(id), clip });
        }
        let quantize = LaunchQuantize::Beats(0.25);
        player.apply_command(TransportCommand::LaunchCommit { quantize });
    };
    player.apply_command(TransportCommand::Play);
    for _ in 0..20 {
        player.process_block(&mut out, 512);
    }

    ALLOCATIONS.store(0, Ordering::Relaxed);
    for round in 0..4 {
        launch(&mut player, Some(round % 2));
        for _ in 0..60 {
            player.process_block(&mut out, 512);
        }
        player.wrap_to(1_000);
    }
    next.adopt(&mut player);
    for _ in 0..60 {
        next.process_block(&mut out, 512);
    }
    launch(&mut next, None);
    for _ in 0..60 {
        next.process_block(&mut out, 512);
    }
    next.apply_command(TransportCommand::BackToArrangement { track: None });
    for _ in 0..20 {
        next.process_block(&mut out, 512);
    }
    assert_eq!(ALLOCATIONS.load(Ordering::Relaxed), 0);
}
