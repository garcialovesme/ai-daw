//! Playing recorded material at another speed or pitch.
//!
//! A [`Stretcher`] follows a curve from output frames to frames of the material, one output frame
//! at a time. Pitch is changed by resampling, which also changes the speed; the stretching methods
//! make up for that by laying out the material `pitch` times longer first. The intermediate signal
//! they produce is called the *strip*: strip frame `s` is heard at output frame `s / pitch`.
//!
//! Strip positions are tied to the curve for every segment anew, so a clip never drifts, however
//! long it is.
//!
//! Everything is allocated on construction; [`Stretcher::next_frame`] and [`Stretcher::seek`] are
//! realtime safe.

use std::ops::Range;
use std::sync::{Arc, OnceLock};

use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};

use crate::audio::DecodedAudio;
use crate::model::WarpMode;
use crate::warp::Curve;

/// Interleaved stereo frame.
type Frame = [f32; 2];

/// How a clip is to be read.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    /// Output frames → frames of the material.
    pub curve: Curve,
    /// Frame at which the material ends.
    pub end: f64,
    pub mode: WarpMode,
    pub pitch_semitones: f64,
    /// Sample rate of the material relative to the output.
    pub source_ratio: f64,
}

impl Reading {
    /// The material sounds as recorded: it can be copied (or resampled) as it is.
    pub fn is_plain(&self) -> bool {
        let unity = |ratio: f64| (ratio - 1.0).abs() < 1e-9;
        self.pitch_semitones.abs() < 1e-9
            && self.curve.constant_slope().is_some_and(|slope| unity(slope / self.source_ratio))
    }

    /// Output frames until the material ends.
    pub fn length(&self) -> u64 {
        self.curve.inverse(self.end).max(0.0).ceil() as u64
    }
}

/// The reader of one clip.
pub struct Stretcher {
    audio: Arc<DecodedAudio>,
    curve: Curve,
    /// Strip frames per output frame.
    pitch: f64,
    length: u64,
    /// Next output frame.
    at: u64,
    method: Method,
}

enum Method {
    RePitch,
    Slices(Slices),
    Strip(Strip),
}

impl Stretcher {
    /// `transients` are the hits in the material; only some modes need them.
    pub fn new(audio: Arc<DecodedAudio>, reading: &Reading, transients: Arc<[u64]>) -> Self {
        let ratio = reading.source_ratio;
        let pitch = 2f64.powf(reading.pitch_semitones / 12.0) * ratio;
        let method = match reading.mode {
            WarpMode::RePitch => Method::RePitch,
            WarpMode::Beats => Method::Slices(Slices::new(reading, &transients)),
            WarpMode::Tones => Method::Strip(Strip::new(TONES_WINDOW, 2, Source::Tones { previous: None })),
            WarpMode::Texture => Method::Strip(Strip::new(4096, 2, Source::Texture)),
            WarpMode::Complex => {
                Method::Strip(Strip::new(4096, 4, Source::Complex(Vocoder::new(4096, transients))))
            }
        };
        let mut stretcher = Self {
            audio,
            curve: reading.curve.clone(),
            pitch,
            length: reading.length(),
            at: 0,
            method,
        };
        stretcher.seek(0);
        if let Method::Strip(strip) = &mut stretcher.method {
            strip.keep_start(&stretcher.audio, &stretcher.curve, pitch);
        }
        stretcher
    }

    /// The output frame that comes next.
    pub fn position(&self) -> u64 {
        self.at
    }

    /// Continue from output frame `at`.
    pub fn seek(&mut self, at: u64) {
        self.at = at;
        match &mut self.method {
            Method::RePitch => {}
            Method::Slices(slices) => slices.seek(at),
            Method::Strip(strip) => strip.seek(at as f64 * self.pitch),
        }
    }

    /// The next output frame, or `None` once the material has ended.
    pub fn next_frame(&mut self) -> Option<(f32, f32)> {
        if self.at >= self.length {
            return None;
        }
        let at = self.at;
        self.at += 1;
        let [l, r] = match &mut self.method {
            Method::RePitch => frame_between(&self.audio, self.curve.at(at as f64)),
            Method::Slices(slices) => slices.next(&self.audio, at, self.pitch),
            Method::Strip(strip) => strip.next(&self.audio, &self.curve, self.pitch),
        };
        Some((l, r))
    }
}

/// One frame of the material; silence outside of it.
#[inline]
fn frame_of(audio: &DecodedAudio, frame: i64) -> Frame {
    let Ok(frame) = usize::try_from(frame) else { return [0.0; 2] };
    let at = frame * audio.channels;
    let Some(&l) = audio.samples.get(at) else { return [0.0; 2] };
    [l, if audio.channels > 1 { audio.samples.get(at + 1).copied().unwrap_or(l) } else { l }]
}

/// Four-point Hermite interpolation.
#[inline]
fn between(p: [Frame; 4], t: f32) -> Frame {
    std::array::from_fn(|c| {
        let [a, b, d, e] = [p[0][c], p[1][c], p[2][c], p[3][c]];
        let c1 = 0.5 * (d - a);
        let c2 = a - 2.5 * b + 2.0 * d - 0.5 * e;
        let c3 = 0.5 * (e - a) + 1.5 * (b - d);
        ((c3 * t + c2) * t + c1) * t + b
    })
}

/// The material at a position between frames.
#[inline]
pub(crate) fn frame_between(audio: &DecodedAudio, position: f64) -> Frame {
    let base = position.floor();
    let i = base as i64;
    let t = (position - base) as f32;
    if t == 0.0 {
        return frame_of(audio, i);
    }
    between(std::array::from_fn(|k| frame_of(audio, i - 1 + k as i64)), t)
}

// ---- Beats ----

/// Crossfade between two slices, in output frames.
const SLICE_FADE: u64 = 96;

#[derive(Clone, Copy)]
struct Slice {
    /// Output frame at which it starts.
    start: f64,
    /// Where it starts in the material, and how many frames it has.
    from: f64,
    frames: f64,
}

impl Slice {
    /// Position in the material at output frame `at`. A slice too short for its gap goes back and
    /// forth over its second half, where the sound of a hit has mostly died away.
    fn position(&self, at: u64, pitch: f64) -> f64 {
        let played = (at as f64 - self.start) * pitch;
        if played <= self.frames || self.frames < 64.0 {
            return self.from + played;
        }
        let half = self.frames * 0.5;
        let back = (played - self.frames) % (2.0 * half);
        self.from + if back < half { self.frames - back } else { back - half + self.frames - half }
    }
}

/// Plays the material hit by hit, each at its own speed but starting on time.
struct Slices {
    slices: Vec<Slice>,
    /// Slice that is playing.
    current: usize,
}

impl Slices {
    fn new(reading: &Reading, transients: &[u64]) -> Self {
        let begin = reading.curve.at(0.0);
        let inside = |t: &f64| *t > begin + 64.0 && *t < reading.end;
        let starts: Vec<f64> = std::iter::once(begin)
            .chain(transients.iter().map(|t| *t as f64).filter(inside))
            .collect();
        let ends = starts[1..].iter().copied().chain([reading.end]);
        let slices = starts
            .iter()
            .zip(ends)
            .map(|(&from, end)| Slice {
                start: reading.curve.inverse(from),
                from,
                frames: end - from,
            })
            .collect();
        Slices { slices, current: 0 }
    }

    fn seek(&mut self, at: u64) {
        let next = self.slices.partition_point(|s| s.start <= at as f64);
        self.current = next.saturating_sub(1);
    }

    fn next(&mut self, audio: &DecodedAudio, at: u64, pitch: f64) -> Frame {
        while self.slices.get(self.current + 1).is_some_and(|s| s.start <= at as f64) {
            self.current += 1;
        }
        let slice = self.slices[self.current];
        let new = frame_between(audio, slice.position(at, pitch));
        let age = at as f64 - slice.start;
        if self.current == 0 || age >= SLICE_FADE as f64 {
            return new;
        }
        let old = self.slices[self.current - 1];
        let played = (slice.start - old.start) * pitch;
        // The one before goes on the way it was going, rather than turning around at its end.
        let position = if played <= old.frames {
            old.from + (at as f64 - old.start) * pitch
        } else {
            old.position(at, pitch)
        };
        let old = frame_between(audio, position);
        let t = age as f32 / SLICE_FADE as f32;
        [0, 1].map(|c| old[c] + (new[c] - old[c]) * t)
    }
}

// ---- Overlapping segments ----

/// The strip, made from overlapping windowed segments of the material.
struct Strip {
    source: Source,
    /// Hann window, scaled so that overlapping segments add up to the original level.
    window: Vec<f32>,
    /// Strip frames from one segment to the next.
    hop: usize,
    /// Number of the next segment. Segment `n` starts at strip frame `n * hop`.
    segment: i64,
    /// Finished frames, followed by a window's worth still being added to.
    frames: Vec<Frame>,
    finished: usize,
    /// Read position in `frames`.
    read: f64,
    /// The state right after a jump to the start, so that launching a clip costs nothing.
    start: Option<Box<Start>>,
}

struct Start {
    segment: i64,
    frames: Vec<Frame>,
    finished: usize,
    read: f64,
    source: Source,
}

#[derive(Clone)]
enum Source {
    /// Each segment is moved to where it continues the one before best.
    Tones { previous: Option<i64> },
    /// Segments are scattered a little, which blurs repetitions.
    Texture,
    Complex(Vocoder),
}

/// Frames kept before the read position, for interpolation.
const KEPT: usize = 2;

impl Strip {
    fn new(window: usize, overlap: usize, source: Source) -> Self {
        let hop = window / overlap;
        // The vocoder has windowed its segments once already; squared windows add up to 1.5.
        let sum = if matches!(source, Source::Complex(_)) { 1.5 } else { overlap as f32 / 2.0 };
        Strip {
            source,
            window: (0..window).map(|i| hann(i, window) / sum).collect(),
            hop,
            segment: 0,
            frames: vec![[0.0; 2]; 2 * window + 2 * hop + 8],
            finished: 0,
            read: 0.0,
            start: None,
        }
    }

    fn seek(&mut self, strip: f64) {
        if let Some(start) = self.start.as_deref().filter(|_| strip == 0.0) {
            self.segment = start.segment;
            self.frames.copy_from_slice(&start.frames);
            self.finished = start.finished;
            self.read = start.read;
            self.source.restore(&start.source);
            return;
        }
        // Start early enough for all the segments that overlap the position.
        let warm_up = (self.window.len() / self.hop) as i64;
        self.segment = (strip / self.hop as f64).floor() as i64 - warm_up;
        self.read = strip - (self.segment * self.hop as i64) as f64;
        self.finished = 0;
        self.frames.fill([0.0; 2]);
        self.source.reset();
    }

    /// Remember the present state as the one at the start. Not realtime safe.
    fn keep_start(&mut self, audio: &DecodedAudio, curve: &Curve, pitch: f64) {
        self.fill(audio, curve, pitch);
        self.start = Some(Box::new(Start {
            segment: self.segment,
            frames: self.frames.clone(),
            finished: self.finished,
            read: self.read,
            source: self.source.clone(),
        }));
    }

    /// Make sure the frames around the read position are finished.
    fn fill(&mut self, audio: &DecodedAudio, curve: &Curve, pitch: f64) {
        while self.read as usize + 3 > self.finished {
            self.make_room();
            self.add_segment(audio, curve, pitch);
        }
    }

    fn next(&mut self, audio: &DecodedAudio, curve: &Curve, pitch: f64) -> Frame {
        self.fill(audio, curve, pitch);
        let i = self.read as usize;
        let t = (self.read - i as f64) as f32;
        self.read += pitch;
        if t == 0.0 {
            return self.frames[i];
        }
        let p = &self.frames;
        between([p[i.saturating_sub(1)], p[i], p[i + 1], p[i + 2]], t)
    }

    /// Drop frames that have been read if the next segment would not fit.
    fn make_room(&mut self) {
        let window = self.window.len();
        if self.finished + window <= self.frames.len() {
            return;
        }
        let drop = (self.read as usize).saturating_sub(KEPT).min(self.finished);
        let used = self.finished + window - self.hop;
        self.frames.copy_within(drop..used, 0);
        self.frames[used - drop..].fill([0.0; 2]);
        self.finished -= drop;
        self.read -= drop as f64;
    }

    fn add_segment(&mut self, audio: &DecodedAudio, curve: &Curve, pitch: f64) {
        let window = self.window.len();
        // The middle of the segment is placed exactly; its edges are faint.
        let begin = (self.segment * self.hop as i64) as f64;
        let half = window as f64 / 2.0;
        let middle = curve.at((begin + half) / pitch);
        let nominal = (middle - half).round() as i64;
        let out = &mut self.frames[self.finished..self.finished + window];
        match &mut self.source {
            Source::Tones { previous } => {
                // Continuing straight on is best if that is the place already.
                let from = match *previous {
                    Some(p) if p + self.hop as i64 == nominal => nominal,
                    Some(p) => nominal + best_offset(audio, p + self.hop as i64, nominal),
                    None => nominal,
                };
                *previous = Some(from);
                add_windowed(out, audio, from, &self.window);
            }
            Source::Texture => {
                let spread = window as i64 / 4;
                let from = nominal + scatter(self.segment) % spread;
                add_windowed(out, audio, from, &self.window);
            }
            Source::Complex(vocoder) => {
                let (hit, next_hit) = vocoder.hits_around(middle, self.hop);
                let mut from = nominal;
                if let Some(hit) = hit {
                    // Put the hit itself on time, rather than the middle of the segment, and
                    // replace what comes after it with the material as it is.
                    let at = curve.inverse(hit as f64) * pitch - begin;
                    from = (hit as f64 - at).round() as i64;
                    vocoder.previous = None;
                    for i in (hit - from).max(0) as usize..window {
                        let earlier = (i + self.hop..window).step_by(self.hop);
                        let weight: f32 = earlier.map(|k| self.window[k] * vocoder.window[k]).sum();
                        out[i] = frame_of(audio, from + i as i64).map(|x| x * weight);
                    }
                }
                let made = vocoder.segment(audio, from, self.hop, next_hit);
                for ((out, x), w) in out.iter_mut().zip(made).zip(&self.window) {
                    out[0] += x.re * w;
                    out[1] += x.im * w;
                }
            }
        }
        self.segment += 1;
        self.finished += self.hop;
    }
}

impl Source {
    fn reset(&mut self) {
        match self {
            Source::Tones { previous } => *previous = None,
            Source::Texture => {}
            Source::Complex(vocoder) => vocoder.previous = None,
        }
    }

    fn restore(&mut self, saved: &Source) {
        match (self, saved) {
            (Source::Tones { previous }, Source::Tones { previous: saved }) => *previous = *saved,
            (Source::Complex(vocoder), Source::Complex(saved)) => {
                vocoder.previous = saved.previous;
                vocoder.spectrum.copy_from_slice(&saved.spectrum);
                vocoder.turn.copy_from_slice(&saved.turn);
            }
            _ => {}
        }
    }
}

fn add_windowed(out: &mut [Frame], audio: &DecodedAudio, from: i64, window: &[f32]) {
    for (i, (out, w)) in out.iter_mut().zip(window).enumerate() {
        let x = frame_of(audio, from + i as i64);
        out[0] += x[0] * w;
        out[1] += x[1] * w;
    }
}

/// A repeatable pseudo-random number, positive or negative.
fn scatter(n: i64) -> i64 {
    let mut x = n as u64 ^ 0x9E37_79B9_7F4A_7C15;
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    (x >> 32) as i64 - (1 << 31)
}

/// Periodic Hann window.
fn hann(i: usize, n: usize) -> f32 {
    0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos()
}

// ---- Tones ----

/// Farthest a segment is moved, in frames: half a period of the lowest bass note.
const SEARCH: i64 = 1024;
/// The first, rough search looks at every fourth frame only. Much coarser, and it would mistake
/// one hit for another.
const COARSE: usize = 4;
/// Frames compared: the half of a segment that overlaps the one before.
const OVERLAP: usize = TONES_WINDOW / 2;
const TONES_WINDOW: usize = 1024;

/// How far to move the segment at `nominal` so that its first half resembles the material at
/// `continued`, which is what the segment before fades out with.
fn best_offset(audio: &DecodedAudio, continued: i64, nominal: i64) -> i64 {
    // Copies, so that the search runs over plain memory. The likeness of `n` frames to the wanted
    // ones is their product, relative to their own loudness.
    let mono = |out: &mut [f32], from: i64| {
        for (i, out) in out.iter_mut().enumerate() {
            let [l, r] = frame_of(audio, from + i as i64);
            *out = l + r;
        }
    };
    let mut wanted = [0.0f32; OVERLAP];
    mono(&mut wanted, continued);
    if dot(&wanted, &wanted) < 1e-9 {
        return 0;
    }
    let mut near = [0.0f32; 2 * SEARCH as usize + OVERLAP];
    mono(&mut near, nominal - SEARCH);
    let likeness = |own: &[f32], wanted: &[f32]| dot(own, wanted) / (dot(own, own) + 1e-9).sqrt();
    let best = |scores: &mut dyn Iterator<Item = (i64, f32)>| {
        scores.max_by(|a, b| a.1.total_cmp(&b.1)).map_or(0, |(offset, _)| offset)
    };

    let sparse_wanted: [f32; OVERLAP / COARSE] = std::array::from_fn(|i| wanted[i * COARSE]);
    let sparse: [f32; (2 * SEARCH as usize + OVERLAP) / COARSE] =
        std::array::from_fn(|i| near[i * COARSE]);
    let rough = best(&mut sparse.windows(OVERLAP / COARSE).enumerate().map(|(i, own)| {
        ((i * COARSE) as i64 - SEARCH, likeness(own, &sparse_wanted))
    }));
    let around = (rough - COARSE as i64).max(-SEARCH)..=(rough + COARSE as i64).min(SEARCH);
    best(&mut around.map(|offset| {
        let at = (offset + SEARCH) as usize;
        (offset, likeness(&near[at..at + OVERLAP], &wanted))
    }))
}

/// Sum of products, in lanes the compiler can turn into vector instructions.
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut lanes = [0.0f32; 8];
    for (a, b) in a.chunks_exact(8).zip(b.chunks_exact(8)) {
        for i in 0..8 {
            lanes[i] += a[i] * b[i];
        }
    }
    lanes.iter().sum()
}

// ---- Complex ----

/// Phase vocoder. Left and right travel through the transform as one complex signal, and are
/// always turned by the same angle, so the stereo image stays as it is.
#[derive(Clone)]
struct Vocoder {
    transients: Arc<[u64]>,
    forward: Arc<dyn Fft<f32>>,
    backward: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    /// Where the segment before was taken from.
    previous: Option<i64>,
    /// Its spectrum.
    spectrum: Vec<Complex32>,
    /// By how much each bin is turned to continue the segment before; one half, the other mirrors it.
    turn: Vec<Complex32>,
    next_turn: Vec<Complex32>,
    /// What the material sounds like one hop earlier.
    earlier: Vec<Complex32>,
    now: Vec<Complex32>,
    loudness: Vec<f32>,
    scratch: Vec<Complex32>,
}

impl Vocoder {
    fn new(size: usize, transients: Arc<[u64]>) -> Self {
        static PLANS: OnceLock<[Arc<dyn Fft<f32>>; 2]> = OnceLock::new();
        let [forward, backward] = PLANS
            .get_or_init(|| {
                let mut planner = FftPlanner::new();
                [planner.plan_fft_forward(size), planner.plan_fft_inverse(size)]
            })
            .clone();
        let scratch = forward.get_inplace_scratch_len().max(backward.get_inplace_scratch_len());
        let zero = Complex32::new(0.0, 0.0);
        Vocoder {
            transients,
            forward,
            backward,
            window: (0..size).map(|i| hann(i, size)).collect(),
            previous: None,
            spectrum: vec![zero; size],
            turn: vec![Complex32::new(1.0, 0.0); size / 2 + 1],
            next_turn: vec![Complex32::new(1.0, 0.0); size / 2 + 1],
            earlier: vec![zero; size],
            now: vec![zero; size],
            loudness: vec![0.0; size / 2 + 1],
            scratch: vec![zero; scratch],
        }
    }

    /// The hit between the middles of the segment before and of one around `middle`, and the
    /// first hit after that.
    fn hits_around(&self, middle: f64, hop: usize) -> (Option<i64>, Option<i64>) {
        let next = self.transients.partition_point(|t| *t as f64 <= middle);
        let after = self.transients.get(next).map(|t| *t as i64);
        let Some(previous) = self.previous else { return (None, after) };
        let before = previous as f64 + self.window.len() as f64 / 2.0;
        // Material playing at its own speed is on time as it is.
        if (middle - before - hop as f64).abs() < 1e-6 {
            return (None, None);
        }
        let hit = next.checked_sub(1).map(|i| self.transients[i] as i64);
        (hit.filter(|hit| *hit as f64 > before), after)
    }

    /// The segment that starts at frame `from`, continuing the one before, which started `hop`
    /// strip frames earlier. Material from `until` on is left out: it is a hit, which would be
    /// heard too early.
    fn segment(
        &mut self,
        audio: &DecodedAudio,
        from: i64,
        hop: usize,
        until: Option<i64>,
    ) -> &[Complex32] {
        let until = until.unwrap_or(i64::MAX);
        let size = self.window.len();
        let half = size / 2;
        load(&mut self.now, audio, from..until, &self.window);
        self.forward.process_with_scratch(&mut self.now, &mut self.scratch);
        match self.previous {
            // After a jump or a hit, the material's own phases are the right ones.
            None => self.turn.fill(Complex32::new(1.0, 0.0)),
            Some(previous) if previous + hop as i64 == from => {}
            Some(_) => {
                load(&mut self.earlier, audio, from - hop as i64..until, &self.window);
                self.forward.process_with_scratch(&mut self.earlier, &mut self.scratch);
                self.continue_phases();
            }
        }
        self.previous = Some(from);
        self.spectrum.copy_from_slice(&self.now);
        for k in 1..half {
            self.now[k] *= self.turn[k];
            self.now[size - k] *= self.turn[k].conj();
        }
        self.backward.process_with_scratch(&mut self.now, &mut self.scratch);
        let scale = 1.0 / size as f32;
        for x in &mut self.now {
            *x *= scale;
        }
        &self.now
    }

    /// Between the material one hop earlier and now, every partial moved on by some angle. Turn
    /// the peaks of the spectrum so that they move by the same angle from the segment before, and
    /// the bins around each peak along with it.
    fn continue_phases(&mut self) {
        let size = self.window.len();
        let half = size / 2;
        for k in 1..half {
            self.loudness[k] = self.now[k].norm_sqr() + self.now[size - k].norm_sqr();
        }
        let is_peak = |l: &[f32], k: usize| {
            l[k] > l[k - 1] && l[k] >= l[k + 1] && l[k] > l[k - 2] && l[k] >= l[k + 2]
        };
        let mut done = 1;
        let mut last: Option<(usize, Complex32)> = None;
        for k in 2..half - 1 {
            if !is_peak(&self.loudness, k) {
                continue;
            }
            // Left and right together: the angle from `earlier` to the segment before.
            let angle = self.spectrum[k] * self.earlier[k].conj()
                + self.spectrum[size - k].conj() * self.earlier[size - k];
            let length = angle.norm();
            let turn = if length > 1e-20 { self.turn[k] * angle / length } else { self.turn[k] };
            // Rounding would slowly change the level.
            let turn = turn / turn.norm();
            if let Some((peak, before)) = last {
                let border = (peak + k).div_ceil(2);
                self.next_turn[done..border].fill(before);
                done = border;
            }
            last = Some((k, turn));
        }
        if let Some((_, turn)) = last {
            self.next_turn[done..half].fill(turn);
            std::mem::swap(&mut self.turn, &mut self.next_turn);
        }
    }
}

/// Windowed material, left as the real and right as the imaginary part.
fn load(out: &mut [Complex32], audio: &DecodedAudio, frames: Range<i64>, window: &[f32]) {
    for (i, (out, w)) in out.iter_mut().zip(window).enumerate() {
        let frame = frames.start + i as i64;
        let [l, r] = if frame < frames.end { frame_of(audio, frame) } else { [0.0; 2] };
        *out = Complex32::new(l * w, r * w);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transients::tests::hits_at;

    const SR: f64 = 48_000.0;
    const MODES: [WarpMode; 5] = [
        WarpMode::Beats,
        WarpMode::Tones,
        WarpMode::Texture,
        WarpMode::RePitch,
        WarpMode::Complex,
    ];

    fn sine(hz: f64, frames: usize, sample_rate: f64) -> Arc<DecodedAudio> {
        let samples = (0..frames)
            .map(|i| (0.5 * (std::f64::consts::TAU * hz * i as f64 / sample_rate).sin()) as f32);
        Arc::new(DecodedAudio { samples: samples.collect(), channels: 1, sample_rate })
    }

    fn reading(audio: &DecodedAudio, speed: f64, pitch: f64, mode: WarpMode) -> Reading {
        let source_ratio = audio.sample_rate / SR;
        Reading {
            curve: Curve::line((0.0, 0.0), speed * source_ratio),
            end: audio.frames() as f64,
            mode,
            pitch_semitones: pitch,
            source_ratio,
        }
    }

    fn open(audio: &Arc<DecodedAudio>, reading: &Reading) -> Stretcher {
        Stretcher::new(audio.clone(), reading, crate::transients::transients(audio))
    }

    fn read(stretcher: &mut Stretcher) -> Vec<f32> {
        std::iter::from_fn(|| stretcher.next_frame()).map(|(l, _)| l).collect()
    }

    /// Frequency from the rising zero crossings in the middle of the signal.
    fn frequency(samples: &[f32]) -> f64 {
        let middle = &samples[samples.len() / 4..samples.len() * 3 / 4];
        let crossings: Vec<f64> = middle
            .windows(2)
            .enumerate()
            .filter(|(_, w)| w[0] < 0.0 && w[1] >= 0.0)
            .map(|(i, w)| i as f64 + f64::from(-w[0] / (w[1] - w[0])))
            .collect();
        (crossings.len() - 1) as f64 / (crossings[crossings.len() - 1] - crossings[0]) * SR
    }

    #[test]
    fn at_its_own_speed_and_pitch_the_material_comes_out_unchanged() {
        let audio = Arc::new(hits_at(&[3_000, 20_000], 40_000, SR));
        for mode in [WarpMode::Beats, WarpMode::Tones, WarpMode::RePitch, WarpMode::Complex] {
            let out = read(&mut open(&audio, &reading(&audio, 1.0, 0.0, mode)));
            assert_eq!(out.len(), 40_000);
            for (i, (a, b)) in out.iter().zip(audio.samples.iter()).enumerate() {
                assert!((a - b).abs() < 1e-3, "{mode:?} frame {i}: {a} != {b}");
            }
        }
    }

    #[test]
    fn speed_leaves_the_pitch_alone_and_pitch_the_speed() {
        for (hz, rate) in [(82.41, 48_000.0), (440.0, 44_100.0), (1_500.0, 96_000.0)] {
            let audio = sine(hz, rate as usize * 2, rate);
            for (speed, pitch) in [(0.7, 0.0), (1.5, 0.0), (1.0, 7.0), (1.25, -5.0)] {
                for mode in [WarpMode::Tones, WarpMode::Complex] {
                    let out = read(&mut open(&audio, &reading(&audio, speed, pitch, mode)));
                    assert!((out.len() as f64 - 2.0 * SR / speed).abs() < 2.0);
                    let wanted = hz * 2f64.powf(pitch / 12.0);
                    let found = frequency(&out);
                    assert!(
                        (found / wanted - 1.0).abs() < 0.004,
                        "{mode:?} {hz} Hz ×{speed} {pitch:+}: {found} instead of {wanted}",
                    );
                }
            }
        }
    }

    #[test]
    fn re_pitch_changes_both() {
        let audio = sine(300.0, 96_000, SR);
        let out = read(&mut open(&audio, &reading(&audio, 2.0, 5.0, WarpMode::RePitch)));
        assert_eq!(out.len(), 48_000);
        assert!((frequency(&out) - 600.0).abs() < 0.5);
    }

    #[test]
    fn a_steady_tone_keeps_its_level() {
        let audio = sine(220.0, 96_000, SR);
        for mode in [WarpMode::Tones, WarpMode::Complex] {
            let out = read(&mut open(&audio, &reading(&audio, 0.8, 0.0, mode)));
            for (i, part) in out[4_800..out.len() - 4_800].chunks_exact(2_400).enumerate() {
                let peak = part.iter().fold(0.0f32, |m, x| m.max(x.abs()));
                assert!((0.45..0.55).contains(&peak), "{mode:?} part {i}: {peak}");
            }
        }
    }

    #[test]
    fn hits_land_on_time_even_after_minutes() {
        let beat = 24_000;
        let hits: Vec<usize> = (0..400).map(|i| 1_000 + i * beat).collect();
        let audio = Arc::new(hits_at(&hits, 401 * beat, SR));
        for (mode, tolerance) in [
            (WarpMode::Beats, 60.0),
            (WarpMode::Complex, 60.0),
            (WarpMode::Tones, 1_100.0),
            (WarpMode::RePitch, 60.0),
        ] {
            for speed in [0.83, 1.21] {
                let mut stretcher = open(&audio, &reading(&audio, speed, 0.0, mode));
                for hit in [hits[1], hits[380]] {
                    let expected = hit as f64 / speed;
                    let from = expected as u64 - 4_000;
                    stretcher.seek(from);
                    let out: Vec<f32> =
                        (0..8_000).map(|_| stretcher.next_frame().unwrap().0).collect();
                    let peak = out.iter().fold(0.0f32, |m, x| m.max(x.abs()));
                    let first = out.iter().position(|x| x.abs() > peak * 0.35).unwrap();
                    let late = (from + first as u64) as f64 - expected;
                    assert!(late.abs() < tolerance, "{mode:?} ×{speed}: {late} frames off");
                }
            }
        }
    }

    #[test]
    fn jumping_to_the_start_repeats_it_exactly() {
        let audio = Arc::new(hits_at(&[500, 9_000, 30_000], 48_000, SR));
        for mode in MODES {
            let mut stretcher = open(&audio, &reading(&audio, 0.9, 2.0, mode));
            let first = read(&mut stretcher);
            stretcher.seek(0);
            assert_eq!(read(&mut stretcher), first, "{mode:?}");
        }
    }

    #[test]
    fn the_stereo_image_stays_put() {
        // Right is left at half the level: whatever happens to one happens to the other.
        let mono = hits_at(&[1_000, 13_000, 25_000], 48_000, SR);
        let samples = mono.samples.iter().flat_map(|x| [*x, x * 0.5]).collect();
        let audio = Arc::new(DecodedAudio { samples, channels: 2, sample_rate: SR });
        for mode in MODES {
            let mut stretcher = open(&audio, &reading(&audio, 0.75, 3.0, mode));
            while let Some((l, r)) = stretcher.next_frame() {
                assert!((l * 0.5 - r).abs() < 1e-3, "{mode:?}: {l} {r}");
            }
        }
    }

    #[test]
    fn nothing_blows_up_at_the_extremes() {
        let audio = Arc::new(hits_at(&[0, 5_000], 12_000, 44_100.0));
        for mode in MODES {
            for (speed, pitch) in [(0.25, -24.0), (4.0, 24.0), (4.0, -24.0), (0.25, 24.0)] {
                let mut stretcher = open(&audio, &reading(&audio, speed, pitch, mode));
                stretcher.seek(777);
                let out = read(&mut stretcher);
                assert!(out.iter().all(|x| x.abs() < 4.0), "{mode:?} ×{speed} {pitch:+}");
            }
        }
    }
}
