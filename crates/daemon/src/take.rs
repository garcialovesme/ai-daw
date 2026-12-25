//! Recording a track's input when it comes from inside the project: another track, or the main
//! output. Recording from an audio device lives in `audio`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use ai_daw_engine::capture::{CaptureCursor, CaptureKind, CapturedNote};
use ai_daw_engine::meter::MeterBank;
use ai_daw_engine::model::{Note, Project, TrackId, TrackInput, TrackKind};
use ai_daw_engine::tempo::TempoMap;

/// How often the audio thread's buffers are emptied. They hold more than two seconds.
const DRAIN_EVERY: Duration = Duration::from_millis(30);

/// What there is to record at the input of a track; `None` = an audio device or a MIDI keyboard.
pub fn internal_source(project: &Project, track: TrackId) -> Option<CaptureKind> {
    let t = project.track(track)?;
    let kind = project.track_kind(t);
    let is_fed = project.tracks.iter().any(|other| {
        other.midi_output().is_some_and(|to| to.track == track && to.track_in)
    });
    match (kind, t.routing.input) {
        (TrackKind::Audio, TrackInput::Resampling) => Some(CaptureKind::Resampling),
        (TrackKind::Audio, _) => t.input_track().map(|_| CaptureKind::Audio),
        (TrackKind::Midi, _) => (is_fed || t.input_track().is_some()).then_some(CaptureKind::Midi),
    }
}

/// What one track recorded.
#[derive(Debug, Default)]
pub struct Take {
    /// Playhead at the first frame.
    pub start: u64,
    /// Interleaved stereo; empty for a MIDI take.
    pub audio: Vec<f32>,
    pub notes: Vec<CapturedNote>,
    pub frames: u64,
}

/// A recording in progress.
pub struct Recording {
    stop: Arc<AtomicBool>,
    tracks: Vec<(TrackId, JoinHandle<Take>)>,
}

impl Recording {
    /// Record the inputs of `tracks` from the moment the transport runs.
    pub fn start(meter: &Arc<MeterBank>, tracks: &[(TrackId, CaptureKind)]) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let tracks = tracks
            .iter()
            .filter(|(track, kind)| meter.captures().open(*track, *kind).is_some())
            .map(|&(track, _)| {
                let (meter, stop) = (Arc::clone(meter), Arc::clone(&stop));
                (track, std::thread::spawn(move || collect(&meter, track, &stop)))
            })
            .collect();
        Recording { stop, tracks }
    }

    /// Finish and hand over the takes. The transport should have stopped.
    pub fn finish(mut self) -> Vec<(TrackId, Take)> {
        self.stop.store(true, Ordering::Release);
        let tracks = std::mem::take(&mut self.tracks);
        tracks.into_iter().filter_map(|(id, thread)| Some((id, thread.join().ok()?))).collect()
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn collect(meter: &MeterBank, track: TrackId, stop: &AtomicBool) -> Take {
    let mut take = Take::default();
    let Some(slot) = meter.captures().of(track) else { return take };
    let mut cursor = CaptureCursor::default();
    loop {
        let last = stop.load(Ordering::Acquire);
        slot.drain(&mut cursor, &mut take.audio, &mut take.notes);
        if last {
            break;
        }
        std::thread::sleep(DRAIN_EVERY);
    }
    take.frames = slot.frames() as u64;
    if let Some((start, latency)) = slot.start() {
        take.start = start;
        // The signal arrives late by the delay of the plug-ins it went through.
        let late = (latency as usize * 2).min(take.audio.len());
        take.audio.drain(..late);
    }
    slot.close();
    take
}

impl Take {
    /// The notes of a MIDI take as the contents of a clip: start beat, length and notes.
    pub fn to_midi_clip(&self, map: &TempoMap, sample_rate: f64) -> Option<(f64, f64, Vec<Note>)> {
        let beat = |frame: u64| map.seconds_to_beats((self.start + frame) as f64 / sample_rate);
        let start = beat(0);
        let mut open: Vec<CapturedNote> = Vec::new();
        let mut notes: Vec<Note> = Vec::new();
        let mut close = |on: CapturedNote, end: u64| {
            let from = beat(on.frame) - start;
            notes.push(Note {
                id: 0,
                channel: (on.channel > 0).then_some(on.channel),
                pressure: None,
                pitch: on.note,
                start: from,
                duration: (beat(end) - start - from).max(1.0 / 32.0),
                velocity: on.velocity,
                volume: 127,
                offset: 0.0,
                legato: false,
                expr: ai_daw_engine::model::PitchExpression::NONE,
                lyric: None,
            });
        };
        for event in &self.notes {
            let same = |on: &CapturedNote| (on.channel, on.note) == (event.channel, event.note);
            if let Some(index) = open.iter().position(same) {
                close(open.remove(index), event.frame);
            }
            if event.velocity > 0 {
                open.push(*event);
            }
        }
        for on in open {
            close(on, self.frames);
        }
        if notes.is_empty() {
            return None;
        }
        notes.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
        let end = notes.iter().map(|n| n.start + n.duration).fold(beat(self.frames) - start, f64::max);
        Some((start, (end - 1e-6).ceil().max(1.0), notes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captured_messages_become_notes() {
        let map = TempoMap::from_transport(&Project::new("").transport);
        let rate = 48_000.0;
        let beat = map.beats_to_seconds(1.0) * rate;
        let at = |beats: f64| (beats * beat).round() as u64;
        let event = |beats: f64, note, velocity| CapturedNote {
            frame: at(beats),
            channel: 0,
            note,
            velocity,
        };
        let take = Take {
            start: at(4.0),
            notes: vec![
                event(0.5, 60, 100),
                event(1.0, 64, 80),
                event(1.5, 60, 0),
                // Struck again without a note-off, then held to the end.
                event(2.0, 64, 70),
                event(3.0, 10, 0),
            ],
            frames: at(5.5),
            ..Default::default()
        };
        let (start, length, notes) = take.to_midi_clip(&map, rate).unwrap();
        assert!((start - 4.0).abs() < 1e-3);
        assert_eq!(length, 6.0);
        let got: Vec<_> = notes
            .iter()
            .map(|n| (n.pitch, n.velocity, (n.start * 8.0).round(), (n.duration * 8.0).round()))
            .collect();
        assert_eq!(got, [(60, 100, 4.0, 8.0), (64, 80, 8.0, 8.0), (64, 70, 16.0, 28.0)]);
        assert!(Take::default().to_midi_clip(&map, rate).is_none());
    }
}
