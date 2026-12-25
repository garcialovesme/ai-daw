//! Finding the hits in a recording, and from them its tempo.

use std::sync::{Arc, Mutex, Weak};

use crate::audio::DecodedAudio;

/// Frames per step of the envelope: the precision of the first pass.
const HOP: usize = 128;
/// Closest two hits can be, in seconds.
const MIN_GAP: f64 = 0.05;
/// Tempo range searched, in BPM. Half or double of anything falls in it.
const TEMPOS: std::ops::Range<f64> = 75.0..165.0;

/// Positions of the hits in `audio`, in order. Remembered while the material is loaded.
///
/// Not realtime safe.
pub fn transients(audio: &DecodedAudio) -> Arc<[u64]> {
    static KNOWN: Derived<Arc<[u64]>> = Derived::new();
    KNOWN.get(audio, || detect(audio).into())
}

/// The material played backwards. The same `Arc` is returned while the material is loaded, so
/// that players recognise it.
///
/// Not realtime safe.
pub fn reversed(audio: &DecodedAudio) -> Arc<DecodedAudio> {
    static KNOWN: Derived<Arc<DecodedAudio>> = Derived::new();
    KNOWN.get(audio, || {
        let samples = audio.samples.chunks_exact(audio.channels.max(1)).rev().flatten();
        Arc::new(DecodedAudio {
            samples: samples.copied().collect(),
            channels: audio.channels,
            sample_rate: audio.sample_rate,
        })
    })
}

/// Values computed from loaded material, dropped along with it.
struct Derived<T>(Mutex<Vec<(Weak<[f32]>, T)>>);

impl<T: Clone> Derived<T> {
    const fn new() -> Self {
        Derived(Mutex::new(Vec::new()))
    }

    fn get(&self, audio: &DecodedAudio, compute: impl FnOnce() -> T) -> T {
        let key = Arc::downgrade(&audio.samples);
        let find = |known: &mut Vec<(Weak<[f32]>, T)>| {
            known.retain(|(material, _)| material.strong_count() > 0);
            known.iter().find(|(material, _)| material.ptr_eq(&key)).map(|(_, value)| value.clone())
        };
        let lock = || self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(value) = find(&mut lock()) {
            return value;
        }
        let value = compute();
        let mut known = lock();
        // Someone else may have been faster; their value has to win to stay the only one.
        find(&mut known).unwrap_or_else(|| {
            known.push((key, value.clone()));
            value
        })
    }
}

/// Mono mix of `audio`.
fn mono(audio: &DecodedAudio) -> Vec<f32> {
    let scale = 1.0 / audio.channels.max(1) as f32;
    audio
        .samples
        .chunks_exact(audio.channels.max(1))
        .map(|frame| frame.iter().sum::<f32>() * scale)
        .collect()
}

/// Rise of the level per step of [`HOP`] frames, in the lows and the highs together.
fn novelty(samples: &[f32], sample_rate: f64) -> Vec<f32> {
    // One-pole split at about 200 Hz and 2 kHz: enough to notice a hi-hat over a bass note.
    let pole = |hz: f64| (1.0 - (-std::f64::consts::TAU * hz / sample_rate).exp()) as f32;
    let (low_pole, mid_pole) = (pole(200.0), pole(2_000.0));
    let (mut low, mut mid) = (0.0f32, 0.0f32);
    let mut levels: Vec<[f32; 3]> = Vec::with_capacity(samples.len() / HOP + 1);
    for step in samples.chunks(HOP) {
        let mut energy = [0.0f32; 3];
        for &x in step {
            low += (x - low) * low_pole;
            mid += (x - mid) * mid_pole;
            for (sum, band) in energy.iter_mut().zip([low, mid - low, x - mid]) {
                *sum += band * band;
            }
        }
        levels.push(energy.map(|e| (e / step.len() as f32).sqrt()));
    }
    let peak = levels.iter().flatten().copied().fold(0.0f32, f32::max);
    if peak < 1e-4 {
        return vec![0.0; levels.len()];
    }
    // Loudness is logarithmic, but quieter than -50 dB below the peak counts as silence.
    let loudness = |level: f32| (level / peak * 300.0).ln_1p();
    let mut out = vec![0.0; levels.len()];
    for i in 0..levels.len() {
        // Against the average of the few steps before, so that ripple is not a rise.
        let before = &levels[i.saturating_sub(4)..i];
        out[i] = (0..3)
            .map(|band| {
                let past = before.iter().map(|l| l[band]).sum::<f32>() / before.len().max(1) as f32;
                (loudness(levels[i][band]) - loudness(past)).max(0.0)
            })
            .sum();
    }
    out
}

fn detect(audio: &DecodedAudio) -> Vec<u64> {
    let samples = mono(audio);
    let rise = novelty(&samples, audio.sample_rate);
    let gap = ((MIN_GAP * audio.sample_rate) as usize / HOP).max(1);
    let window = gap * 6;
    let mut hits: Vec<u64> = Vec::new();
    let mut last = None::<usize>;
    // Running sum over ±window, for a threshold that adapts to busy passages.
    let mut sum: f32 = rise.iter().take(window).sum();
    for i in 0..rise.len() {
        sum += rise.get(i + window).copied().unwrap_or(0.0);
        if i > window {
            sum -= rise[i - window - 1];
        }
        let span = (i + window + 1).min(rise.len()) - i.saturating_sub(window);
        let threshold = 0.9 + 1.5 * sum / span as f32;
        let around = &rise[i.saturating_sub(gap / 2)..(i + gap / 2 + 1).min(rise.len())];
        let is_peak = rise[i] >= threshold && around.iter().all(|other| *other <= rise[i]);
        if is_peak && last.is_none_or(|l| i - l >= gap) {
            last = Some(i);
            hits.push(attack(&samples, i * HOP) as u64);
        }
    }
    hits.dedup();
    hits
}

/// The frame just before the level starts to climb, near a rise found at `at`.
fn attack(samples: &[f32], at: usize) -> usize {
    const STEP: usize = 16;
    let from = at.saturating_sub(3 * HOP);
    let to = (at + HOP).min(samples.len());
    let level = |i: usize| {
        samples[i..(i + STEP).min(samples.len())].iter().fold(0.0f32, |m, x| m.max(x.abs()))
    };
    let peak = (from..to).step_by(STEP).map(level).fold(0.0f32, f32::max);
    let floor = level(from);
    let threshold = floor + (peak - floor) * 0.1;
    (from..to).step_by(STEP).find(|i| level(*i) > threshold).unwrap_or(at)
}

/// Tempo of a rhythmic recording, in BPM; `None` if no pulse stands out.
///
/// Not realtime safe.
pub fn estimate_tempo(audio: &DecodedAudio) -> Option<f64> {
    let rise = novelty(&mono(audio), audio.sample_rate);
    let steps_per_second = audio.sample_rate / HOP as f64;
    if (rise.len() as f64) < 2.0 * steps_per_second {
        return None;
    }
    let mean = rise.iter().sum::<f32>() / rise.len() as f32;
    let rise: Vec<f32> = rise.iter().map(|r| r - mean).collect();
    let energy: f32 = rise.iter().map(|r| r * r).sum();
    if energy <= f32::EPSILON {
        return None;
    }
    // Similarity to itself `lag` steps later, between whole steps by interpolation.
    let most = ((4.0 * 60.0 / TEMPOS.start * steps_per_second) as usize + 2).min(rise.len());
    let similarity: Vec<f32> = (0..most)
        .map(|lag| {
            let sum: f32 = rise.iter().zip(&rise[lag..]).map(|(a, b)| a * b).sum();
            sum / energy * rise.len() as f32 / (rise.len() - lag) as f32
        })
        .collect();
    let at = |lag: f64| {
        let i = lag as usize;
        match (similarity.get(i), similarity.get(i + 1)) {
            (Some(a), Some(b)) => a + (b - a) * lag.fract() as f32,
            _ => 0.0,
        }
    };
    // A beat repeats after one, two and four of its lengths; the longer ones make it precise.
    let score = |bpm: f64| {
        let beat = 60.0 / bpm * steps_per_second;
        // Of related tempos, prefer the one people tap.
        let habit = 1.0 - 0.25 * (bpm / 115.0).log2().abs() as f32;
        (at(beat) + at(2.0 * beat) + at(4.0 * beat)) * habit
    };
    let candidates = ((TEMPOS.end - TEMPOS.start) / 0.05) as usize;
    let (bpm, best) = (0..candidates)
        .map(|i| TEMPOS.start + i as f64 * 0.05)
        .map(|bpm| (bpm, score(bpm)))
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    (best > 0.3).then_some(bpm)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Decaying noise bursts at the given frames.
    pub(crate) fn hits_at(frames: &[usize], len: usize, sample_rate: f64) -> DecodedAudio {
        let mut samples = vec![0.0f32; len];
        let mut seed = 1u32;
        for &at in frames {
            for (i, out) in samples[at.min(len)..].iter_mut().take(6_000).enumerate() {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = seed as f32 / u32::MAX as f32 * 2.0 - 1.0;
                *out += noise * 0.7 * (-(i as f32) / 900.0).exp();
            }
        }
        DecodedAudio { samples: samples.into(), channels: 1, sample_rate }
    }

    #[test]
    fn finds_every_hit_within_a_millisecond() {
        let expected = [2_000, 14_000, 26_500, 33_000, 60_000, 61_000 + 4_000];
        let found = transients(&hits_at(&expected, 80_000, 48_000.0));
        assert_eq!(found.len(), expected.len(), "{found:?}");
        for (found, expected) in found.iter().zip(expected) {
            assert!((*found as i64 - expected as i64).abs() <= 48, "{found} for {expected}");
        }
    }

    #[test]
    fn a_steady_tone_and_silence_have_no_hits_after_the_start() {
        let tone: Vec<f32> = (0..96_000).map(|i| (i as f32 * 0.02).sin() * 0.5).collect();
        for samples in [tone, vec![0.0; 96_000]] {
            let audio = DecodedAudio { samples: samples.into(), channels: 1, sample_rate: 48_000.0 };
            assert!(transients(&audio).iter().all(|t| *t < 500));
        }
    }

    #[test]
    fn estimates_the_tempo_of_a_beat() {
        for bpm in [82.0, 97.5, 120.0, 140.0] {
            let beat = 60.0 / bpm * 44_100.0;
            let frames: Vec<usize> = (0..32).map(|i| (i as f64 * beat) as usize).collect();
            let audio = hits_at(&frames, (32.0 * beat) as usize, 44_100.0);
            let found = estimate_tempo(&audio).expect("a pulse");
            assert!((found - bpm).abs() < 0.3, "{found} for {bpm}");
        }
        let silence = DecodedAudio {
            samples: vec![0.0; 200_000].into(),
            channels: 1,
            sample_rate: 48_000.0,
        };
        assert_eq!(estimate_tempo(&silence), None);
    }

    #[test]
    fn reversing_twice_gives_the_material_back() {
        let audio = DecodedAudio {
            samples: vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0].into(),
            channels: 2,
            sample_rate: 48_000.0,
        };
        let backwards = reversed(&audio);
        assert_eq!(backwards.samples[..], [5.0, 6.0, 3.0, 4.0, 1.0, 2.0]);
        assert!(Arc::ptr_eq(&backwards, &reversed(&audio)));
        assert_eq!(reversed(&backwards).samples, audio.samples);
    }
}
