//! Session View playback: one launched clip per track, locked to the beat grid.
//!
//! Every event time is computed from the beat the current pass started on, never by adding up
//! rounded frame counts, so a loop stays on the grid however long it runs.
//!
//! Audio thread code: nothing here allocates once a [`LaunchVoice`] is built.

use ai_daw_plugin_api::{MidiEvent, TimedMidiEvent};

use crate::model::{ClipId, LaunchQuantize};
use crate::player::{
    audio_cursor, drain_release, make_stretcher, mix_audio_clip, note_spans, release_held,
    same_material, sounding_at, track_held, AudioPlayback, NoteBits, NoteSpan,
};
use crate::schedule::{ScheduledLaunchClip, ScheduledMidi, TICKS_PER_BEAT};
use crate::tempo::TempoMap;

/// Length of the fade that hides the edge of audio which is cut or started mid-wave.
const FADE_FRAMES: usize = 128;
/// Stretches of audio one block can be made of (a block may span several short passes).
const SEGMENT_CAPACITY: usize = 64;
/// Positions closer than this many beats count as the same.
const EPSILON: f64 = 1e-6;

/// Converts between beats and frames.
#[derive(Clone, Copy)]
pub(crate) struct Clock<'a> {
    pub map: &'a TempoMap,
    pub sample_rate: f64,
}

impl Clock<'_> {
    /// Frame of a beat. Beats before the song start (a clip that keeps playing across a jump
    /// back) lie on an extension of the opening tempo.
    pub fn frame(&self, beat: f64) -> i64 {
        let seconds = if beat >= 0.0 {
            self.map.beats_to_seconds(beat)
        } else {
            beat * 60.0 / self.map.tempo_at(0.0)
        };
        (seconds * self.sample_rate).round() as i64
    }

    pub fn beat(&self, frame: u64) -> f64 {
        self.map.seconds_to_beats(frame as f64 / self.sample_rate)
    }

    /// First point of the launch grid at or after `beat`.
    pub fn next_grid(&self, beat: f64, quantize: LaunchQuantize) -> f64 {
        match quantize {
            LaunchQuantize::None => beat,
            LaunchQuantize::Beats(step) => ((beat - EPSILON) / step).ceil().max(0.0) * step,
            LaunchQuantize::Bars(every) => {
                let every = i32::from(every.max(1));
                let (mut number, mut start) = self.map.bar_info_at(beat + EPSILON);
                while start < beat - EPSILON || number % every != 0 {
                    let (num, den) = self.map.meter_at(start + EPSILON);
                    let length = f64::from(num.max(1)) * 4.0 / f64::from(den.max(1));
                    (number, start) = self.map.bar_info_at(start + length + EPSILON);
                }
                start
            }
        }
    }
}

/// A clip that can be launched.
pub(crate) struct LaunchClip {
    id: ClipId,
    length: f64,
    looped: bool,
    /// Sorted; `frame` holds ticks from the start of the clip.
    events: Vec<ScheduledMidi>,
    spans: Vec<NoteSpan>,
    span_max_end: Vec<u64>,
    audio: Option<AudioPlayback>,
    /// Frames of `audio` played in the current pass.
    audio_frames: u64,
}

impl LaunchClip {
    /// `events` must already be adapted to the track's instrument.
    pub fn new(clip: &ScheduledLaunchClip, events: Vec<ScheduledMidi>) -> Self {
        let (spans, span_max_end) = note_spans(&events);
        LaunchClip {
            id: clip.clip,
            length: clip.length,
            looped: clip.looped,
            events,
            spans,
            span_max_end,
            audio: clip.audio.as_ref().map(|audio| AudioPlayback {
                stretch: make_stretcher(audio),
                cursor: audio.offset_frames as f64,
                adopt_from: None,
                clip: audio.clone(),
            }),
            audio_frames: 0,
        }
    }

    fn seek_audio(&mut self, frames: u64) {
        self.audio_frames = frames;
        if let Some(audio) = self.audio.as_mut() {
            audio.cursor = audio_cursor(&audio.clip, frames);
            if let Some(stretch) = audio.stretch.as_mut() {
                stretch.seek(frames);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Playing {
    index: usize,
    /// Beat on which the current pass started.
    anchor: f64,
    /// Next event of the current pass.
    cursor: usize,
    /// Launched, but nothing rendered yet.
    fresh: bool,
}

#[derive(Clone, Copy)]
struct Queued {
    /// `None` = stop.
    target: Option<ClipId>,
    beat: f64,
}

/// A stretch of the block filled by one clip.
#[derive(Clone, Copy)]
struct Segment {
    index: usize,
    from: usize,
    to: usize,
    /// Rewind the material first.
    restart: bool,
    fade_in: bool,
    fade_out: bool,
}

/// Note bookkeeping shared with the arrangement playback of the same track.
pub(crate) struct Notes<'a> {
    pub out: &'a mut Vec<TimedMidiEvent>,
    pub held: &'a mut NoteBits,
    pub release: &'a mut NoteBits,
    pub audible: bool,
    /// The track uses pitch bend, which has to be re-centred when another clip takes over.
    pub has_pitch: bool,
}

/// The Session View side of a track.
#[derive(Default)]
pub(crate) struct LaunchVoice {
    clips: Vec<LaunchClip>,
    playing: Option<Playing>,
    queued: Option<Queued>,
    staged: Option<Option<ClipId>>,
    /// The arrangement of this track is overridden, whether or not a clip is playing.
    engaged: bool,
    segments: Vec<Segment>,
}

impl LaunchVoice {
    pub fn new(clips: Vec<LaunchClip>) -> Self {
        LaunchVoice { clips, segments: Vec::with_capacity(SEGMENT_CAPACITY), ..Default::default() }
    }

    /// Most events any of the clips holds.
    pub fn max_events(&self) -> usize {
        self.clips.iter().map(|c| c.events.len()).max().unwrap_or(0)
    }

    pub fn has_pitch(&self) -> bool {
        self.clips.iter().flat_map(|c| &c.events).any(|e| {
            matches!(e.event, MidiEvent::PitchBend { .. } | MidiEvent::NotePitch { .. })
        })
    }

    pub fn engaged(&self) -> bool {
        self.engaged
    }

    /// Whether the song must keep running for this track.
    pub fn active(&self) -> bool {
        self.engaged || self.queued.is_some()
    }

    pub fn stage(&mut self, clip: Option<ClipId>) {
        self.staged = Some(clip);
    }

    /// Whether a clip (rather than a stop) is staged.
    pub fn stages_a_clip(&self) -> bool {
        matches!(self.staged, Some(Some(id)) if self.clips.iter().any(|c| c.id == id))
    }

    /// Queue what was staged for `beat`.
    pub fn commit(&mut self, beat: f64) {
        if let Some(target) = self.staged.take() {
            self.queued = Some(Queued { target, beat });
        }
    }

    /// Give the track back to the arrangement. Returns whether it was taken.
    pub fn disengage(&mut self) -> bool {
        self.playing = None;
        self.queued = None;
        self.staged = None;
        std::mem::take(&mut self.engaged)
    }

    /// Carry out a staged stop at once; for when the transport is not running.
    pub fn stop_staged(&mut self) {
        if self.staged.take().is_some() {
            self.queued = None;
            self.playing = None;
        }
    }

    /// The playhead jumped by `beats`; keep playing at the same place in the clip.
    pub fn shift(&mut self, beats: f64) {
        if let Some(p) = self.playing.as_mut() {
            p.anchor += beats;
        }
        if let Some(q) = self.queued.as_mut() {
            q.beat += beats;
        }
    }

    /// Start the playing clip over at the start of the song (after a stop).
    pub fn rewind(&mut self) {
        self.queued = None;
        if let Some(p) = self.playing.as_mut() {
            *p = Playing { index: p.index, anchor: 0.0, cursor: 0, fresh: true };
        }
    }

    /// Frame of this block from which the arrangement is silent.
    pub fn takeover(&self, clock: Clock, block_start: u64, frames: usize) -> usize {
        if self.engaged {
            return 0;
        }
        match self.queued {
            Some(q) => (clock.frame(q.beat) - block_start as i64).clamp(0, frames as i64) as usize,
            None => frames,
        }
    }

    /// Emit the events of one block and note which audio belongs to it.
    pub fn render(&mut self, clock: Clock, block_start: u64, frames: usize, notes: &mut Notes) {
        self.segments.clear();
        let start = block_start as i64;
        let end = start + frames as i64;
        let mut from = start;
        loop {
            let cut = self
                .queued
                .map(|q| (q, clock.frame(q.beat).max(from)))
                .filter(|(_, frame)| *frame < end);
            let until = cut.map_or(end, |(_, frame)| frame);
            self.play(clock, start, from, until, cut.is_some(), notes);
            let Some((queued, frame)) = cut else { return };

            self.queued = None;
            self.engaged = true;
            let offset = (frame - start) as u32;
            release_held(notes.held, notes.release);
            if notes.audible {
                drain_release(notes.release, notes.out, offset);
                if notes.has_pitch {
                    for channel in 0..16u8 {
                        push(notes, offset, channel, MidiEvent::PitchBend { cents: 0 });
                    }
                }
            }
            let index = queued.target.and_then(|id| self.clips.iter().position(|c| c.id == id));
            self.playing = index.map(|index| Playing {
                index,
                // Launched too late to be on the beat? Then the clip starts where we are.
                anchor: if clock.frame(queued.beat) < frame {
                    clock.beat(frame.max(0) as u64)
                } else {
                    queued.beat
                },
                cursor: 0,
                fresh: true,
            });
            from = frame;
        }
    }

    /// Play the current clip from frame `from` up to `until`.
    fn play(
        &mut self,
        clock: Clock,
        block_start: i64,
        mut from: i64,
        until: i64,
        cut: bool,
        notes: &mut Notes,
    ) {
        let LaunchVoice { clips, playing, segments, .. } = self;
        let Some(p) = playing.as_mut() else { return };
        let clip = &clips[p.index];
        if from >= until {
            return;
        }
        let mut restart = p.fresh;
        let mut fade_in = p.fresh;
        p.fresh = false;
        loop {
            let pass_end = clock.frame(p.anchor + clip.length);
            while let Some(event) = clip.events.get(p.cursor) {
                let beat = p.anchor + event.frame as f64 / TICKS_PER_BEAT;
                let frame = clock.frame(beat).min(pass_end);
                if frame >= until {
                    break;
                }
                let offset = (frame.max(from) - block_start) as u32;
                // A full buffer delays the rest to the next block instead of losing it.
                if notes.out.len() >= notes.out.capacity() {
                    return;
                }
                push(notes, offset, event.channel, event.event);
                p.cursor += 1;
            }
            let to = pass_end.clamp(from, until);
            let more = pass_end < until;
            if clip.audio.is_some() && to > from && segments.len() < SEGMENT_CAPACITY {
                segments.push(Segment {
                    index: p.index,
                    from: (from - block_start) as usize,
                    to: (to - block_start) as usize,
                    restart,
                    fade_in,
                    fade_out: (cut && !more) || (more && !clip.looped),
                });
            }
            if !more {
                return;
            }
            if !clip.looped {
                *playing = None;
                return;
            }
            p.anchor += clip.length;
            p.cursor = 0;
            from = to;
            restart = true;
            fade_in = false;
        }
    }

    /// Add the audio noted by [`LaunchVoice::render`]. A muted track passes no buffers and only
    /// keeps its place.
    pub fn mix(&mut self, mut buffers: Option<(&mut [f32], &mut [f32])>) {
        for segment in self.segments.drain(..) {
            let clip = &mut self.clips[segment.index];
            if segment.restart {
                clip.seek_audio(0);
            }
            let length = segment.to - segment.from;
            let position = clip.audio_frames + length as u64;
            match (buffers.as_mut(), clip.audio.as_mut()) {
                (Some((left, right)), Some(audio)) => {
                    mix_faded(
                        audio,
                        clip.audio_frames,
                        &mut left[segment.from..segment.to],
                        &mut right[segment.from..segment.to],
                        segment.fade_in,
                        segment.fade_out,
                    );
                    clip.audio_frames = position;
                }
                _ => clip.seek_audio(position),
            }
        }
    }

    pub fn publish(&self, meter: &crate::meter::MeterBank, slot: usize, beat: f64) {
        let playing = self.playing.map(|p| (&self.clips[p.index], p.anchor));
        let progress = playing.map_or(0.0, |(clip, anchor)| {
            ((beat - anchor) / clip.length).clamp(0.0, 1.0) as f32
        });
        meter.publish_launch(
            slot,
            self.engaged,
            playing.map(|(clip, _)| clip.id.0),
            self.queued.map(|q| q.target.map(|id| id.0)),
            progress,
        );
    }

    /// Continue what `old` was playing. The playhead is at `frame` of the new project.
    pub fn adopt(&mut self, old: &mut LaunchVoice, clock: Clock, frame: u64) {
        self.engaged = old.engaged;
        self.queued = old.queued;
        self.staged = old.staged.take();
        let Some(before) = old.playing else { return };
        let source = &mut old.clips[before.index];
        let Some(index) = self.clips.iter().position(|c| c.id == source.id) else { return };
        let clip = &mut self.clips[index];
        let beat = clock.beat(frame);
        let mut anchor = before.anchor;
        let passes = ((beat - anchor) / clip.length + EPSILON).floor();
        let same_pass = passes < 1.0;
        if !same_pass {
            // The clip got shorter than the part already played.
            if !clip.looped {
                return;
            }
            anchor += passes * clip.length;
        }
        let cursor = clip.events.partition_point(|e| {
            clock.frame(anchor + e.frame as f64 / TICKS_PER_BEAT) < frame as i64
        });
        // Events of this very frame count as played if the old player got to them.
        let cursor = if same_pass && clip.events == source.events { before.cursor } else { cursor };
        let kept = match (clip.audio.as_mut(), source.audio.as_mut()) {
            (Some(a), Some(b)) if same_pass && same_material(&a.clip, &b.clip) => {
                a.cursor = b.cursor;
                std::mem::swap(&mut a.stretch, &mut b.stretch);
                clip.audio_frames = source.audio_frames;
                true
            }
            _ => false,
        };
        if !kept && !before.fresh {
            clip.seek_audio((frame as i64 - clock.frame(anchor)).max(0) as u64);
        }
        self.playing = Some(Playing { index, anchor, cursor, fresh: before.fresh });
    }

    /// Whether the playing clip has this note sounding at `frame`.
    pub fn sounds(&self, clock: Clock, frame: u64, channel: u8, note: u8) -> bool {
        let Some(p) = self.playing else { return false };
        let clip = &self.clips[p.index];
        let tick = ((clock.beat(frame) - p.anchor) * TICKS_PER_BEAT).round().max(0.0) as u64;
        sounding_at(&clip.spans, &clip.span_max_end, tick, channel, note)
    }
}

fn push(notes: &mut Notes, frame: u32, channel: u8, event: MidiEvent) {
    if notes.out.len() < notes.out.capacity() {
        if notes.audible {
            track_held(notes.held, channel, &event);
        }
        notes.out.push(TimedMidiEvent { frame, channel, event });
    }
}

/// Mix a stretch of a clip that starts at `position`, ramping its edges where asked to.
pub(crate) fn mix_faded(
    audio: &mut AudioPlayback,
    position: u64,
    left: &mut [f32],
    right: &mut [f32],
    fade_in: bool,
    fade_out: bool,
) {
    let frames = left.len();
    let head = if fade_in { frames.min(FADE_FRAMES) } else { 0 };
    let tail = frames - if fade_out { (frames - head).min(FADE_FRAMES) } else { 0 };
    mix_ramp(audio, position, &mut left[..head], &mut right[..head], |x| x);
    mix_audio_clip(
        audio,
        position + head as u64,
        tail - head,
        &mut left[head..tail],
        &mut right[head..tail],
    );
    let at = position + tail as u64;
    mix_ramp(audio, at, &mut left[tail..], &mut right[tail..], |x| 1.0 - x);
}

/// Mix up to [`FADE_FRAMES`] frames, scaled by `gain` of the progress through them.
fn mix_ramp(
    audio: &mut AudioPlayback,
    position: u64,
    left: &mut [f32],
    right: &mut [f32],
    gain: impl Fn(f32) -> f32,
) {
    let frames = left.len();
    let (mut a, mut b) = ([0.0f32; FADE_FRAMES], [0.0f32; FADE_FRAMES]);
    mix_audio_clip(audio, position, frames, &mut a[..frames], &mut b[..frames]);
    for i in 0..frames {
        let g = gain((i as f32 + 0.5) / frames as f32);
        left[i] += a[i] * g;
        right[i] += b[i] * g;
    }
}
