//! Recording what arrives at a track's input from inside the project: another track, or the main
//! output.
//!
//! The audio thread writes into a ring of atomics and never waits; the control side drains it a
//! few times a second. Slots are set up on the control side, so the audio thread allocates nothing.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::atomic::AtomicU32;
use std::sync::OnceLock;

use ai_daw_plugin_api::MidiEvent;

use crate::model::TrackId;

/// Tracks that can record at the same time.
pub const CAPTURE_SLOTS: usize = 16;
/// About 2.7 seconds at 48 kHz.
const RING_FRAMES: usize = 1 << 17;
const RING_NOTES: usize = 1 << 13;

/// What a slot records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CaptureKind {
    /// Audio from the track chosen as input.
    Audio = 0,
    /// Notes from the tracks that play into the input.
    Midi = 1,
    /// The main output.
    Resampling = 2,
}

/// A recorded note message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapturedNote {
    /// Frames since the recording started.
    pub frame: u64,
    pub channel: u8,
    pub note: u8,
    /// 0 for a note-off.
    pub velocity: u8,
}

#[derive(Default)]
pub struct CaptureSlot {
    active: AtomicBool,
    track: AtomicU64,
    kind: AtomicU8,
    /// Playhead at the first recorded frame.
    start: AtomicU64,
    /// How late the signal is, in frames.
    latency: AtomicU64,
    frames: AtomicUsize,
    samples: OnceLock<Box<[AtomicU32]>>,
    notes: OnceLock<Box<[AtomicU64]>>,
    note_count: AtomicUsize,
}

/// The slots shared by the audio thread and the control side.
#[derive(Default)]
pub struct CaptureBank {
    slots: [CaptureSlot; CAPTURE_SLOTS],
}

impl std::fmt::Debug for CaptureBank {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let active = self.slots.iter().filter(|s| s.is_active()).count();
        f.debug_struct("CaptureBank").field("active", &active).finish()
    }
}

/// Read position of the control side.
#[derive(Debug, Default, Clone, Copy)]
pub struct CaptureCursor {
    frames: usize,
    notes: usize,
}

impl CaptureBank {
    /// Record the input of `track` whenever the transport runs. `None` if all slots are taken.
    pub fn open(&self, track: TrackId, kind: CaptureKind) -> Option<&CaptureSlot> {
        let slot = self.slots.iter().find(|s| !s.is_active())?;
        if kind == CaptureKind::Midi {
            slot.notes.get_or_init(|| (0..RING_NOTES * 2).map(|_| AtomicU64::new(0)).collect());
        } else {
            slot.samples.get_or_init(|| (0..RING_FRAMES * 2).map(|_| AtomicU32::new(0)).collect());
        }
        slot.track.store(track.0, Ordering::Relaxed);
        slot.kind.store(kind as u8, Ordering::Relaxed);
        slot.frames.store(0, Ordering::Relaxed);
        slot.note_count.store(0, Ordering::Relaxed);
        slot.latency.store(0, Ordering::Relaxed);
        slot.active.store(true, Ordering::Release);
        Some(slot)
    }

    /// The slot recording `track`.
    pub fn of(&self, track: TrackId) -> Option<&CaptureSlot> {
        self.slots.iter().find(|s| s.is_active() && s.track.load(Ordering::Relaxed) == track.0)
    }

    /// Slot index and kind for `track`, for the audio thread.
    pub(crate) fn find(&self, track: TrackId) -> Option<(usize, CaptureKind)> {
        let index = self
            .slots
            .iter()
            .position(|s| s.is_active() && s.track.load(Ordering::Relaxed) == track.0)?;
        Some((index, self.slots[index].kind()))
    }

    pub(crate) fn slot(&self, index: usize) -> &CaptureSlot {
        &self.slots[index]
    }

    pub(crate) fn any(&self) -> bool {
        self.slots.iter().any(CaptureSlot::is_active)
    }
}

impl CaptureSlot {
    fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub fn kind(&self) -> CaptureKind {
        match self.kind.load(Ordering::Relaxed) {
            0 => CaptureKind::Audio,
            1 => CaptureKind::Midi,
            _ => CaptureKind::Resampling,
        }
    }

    /// Stop recording. The audio thread may still finish the block it is in.
    pub fn close(&self) {
        self.active.store(false, Ordering::Release);
    }

    /// Playhead at the first frame and the delay of the signal; `None` if nothing was recorded.
    pub fn start(&self) -> Option<(u64, u64)> {
        (self.frames.load(Ordering::Acquire) > 0)
            .then(|| (self.start.load(Ordering::Relaxed), self.latency.load(Ordering::Relaxed)))
    }

    /// Audio thread: start a block. Returns the number of frames recorded so far.
    pub(crate) fn begin(&self, position: u64, latency: usize) -> usize {
        let frames = self.frames.load(Ordering::Relaxed);
        if frames == 0 {
            self.start.store(position, Ordering::Relaxed);
            self.latency.store(latency as u64, Ordering::Relaxed);
        }
        frames
    }

    /// Audio thread: one frame of the block that follows the `recorded` frames.
    #[inline]
    pub(crate) fn write(&self, recorded: usize, offset: usize, left: f32, right: f32) {
        if let Some(ring) = self.samples.get() {
            let at = ((recorded + offset) % RING_FRAMES) * 2;
            ring[at].store(left.to_bits(), Ordering::Relaxed);
            ring[at + 1].store(right.to_bits(), Ordering::Relaxed);
        }
    }

    /// Audio thread: the block is complete.
    pub(crate) fn commit(&self, recorded: usize, frames: usize) {
        self.frames.store(recorded + frames, Ordering::Release);
    }

    /// Audio thread: note a message `offset` frames into the block.
    pub(crate) fn write_event(&self, recorded: usize, offset: u32, channel: u8, event: &MidiEvent) {
        let (note, velocity) = match *event {
            MidiEvent::NoteOn { note, velocity } => (note, velocity),
            MidiEvent::NoteOff { note } => (note, 0),
            _ => return,
        };
        let Some(ring) = self.notes.get() else { return };
        let count = self.note_count.load(Ordering::Relaxed);
        let at = (count % RING_NOTES) * 2;
        ring[at].store((recorded + offset as usize) as u64, Ordering::Relaxed);
        let packed = u64::from(channel) << 16 | u64::from(note) << 8 | u64::from(velocity);
        ring[at + 1].store(packed, Ordering::Relaxed);
        self.note_count.store(count + 1, Ordering::Release);
    }

    /// Append what was recorded since the last call: interleaved stereo and note messages.
    pub fn drain(
        &self,
        cursor: &mut CaptureCursor,
        audio: &mut Vec<f32>,
        notes: &mut Vec<CapturedNote>,
    ) {
        let end = self.frames.load(Ordering::Acquire);
        if let (Some(ring), true) = (self.samples.get(), self.kind() != CaptureKind::Midi) {
            // Read too late: keep the timing, lose the sound.
            let lost = (end - cursor.frames).saturating_sub(RING_FRAMES);
            audio.resize(audio.len() + lost * 2, 0.0);
            audio.extend((cursor.frames + lost..end).flat_map(|frame| {
                let at = (frame % RING_FRAMES) * 2;
                [at, at + 1].map(|i| f32::from_bits(ring[i].load(Ordering::Relaxed)))
            }));
        }
        cursor.frames = end;
        let end = self.note_count.load(Ordering::Acquire);
        if let Some(ring) = self.notes.get() {
            for index in cursor.notes.max(end.saturating_sub(RING_NOTES))..end {
                let at = (index % RING_NOTES) * 2;
                let packed = ring[at + 1].load(Ordering::Relaxed);
                notes.push(CapturedNote {
                    frame: ring[at].load(Ordering::Relaxed),
                    channel: (packed >> 16) as u8,
                    note: (packed >> 8) as u8,
                    velocity: packed as u8,
                });
            }
        }
        cursor.notes = end;
    }

    /// Frames recorded so far.
    pub fn frames(&self) -> usize {
        self.frames.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_is_read_back_in_order_and_a_late_reader_keeps_the_timing() {
        let bank = CaptureBank::default();
        let slot = bank.open(TrackId(3), CaptureKind::Audio).unwrap();
        assert!(slot.start().is_none());
        let mut cursor = CaptureCursor::default();
        let (mut audio, mut notes) = (vec![], vec![]);
        let total = RING_FRAMES + 1000;
        for block in 0..total / 100 {
            let recorded = slot.begin(5000 + block as u64 * 100, 7);
            for i in 0..100 {
                slot.write(recorded, i, (recorded + i) as f32, -1.0);
            }
            slot.commit(recorded, 100);
        }
        slot.drain(&mut cursor, &mut audio, &mut notes);
        let frames = total / 100 * 100;
        assert_eq!(audio.len(), frames * 2);
        assert_eq!(audio[(frames - 1) * 2], (frames - 1) as f32);
        assert_eq!(audio[0], 0.0);
        assert_eq!(slot.start(), Some((5000, 7)));
    }

    #[test]
    fn slots_are_reused_and_run_out() {
        let bank = CaptureBank::default();
        for id in 0..CAPTURE_SLOTS as u64 {
            assert!(bank.open(TrackId(id), CaptureKind::Midi).is_some());
        }
        assert!(bank.open(TrackId(99), CaptureKind::Midi).is_none());
        bank.of(TrackId(4)).unwrap().close();
        assert!(bank.open(TrackId(99), CaptureKind::Midi).is_some());
    }
}
