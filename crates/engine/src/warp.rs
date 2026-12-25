//! Where the material of an audio clip falls in time.
//!
//! Three axes are involved: frames of the material, beats of the project, and frames of the
//! output. [`ClipTiming`] relates the first two, [`ClipTiming::playback`] turns that into the
//! curve a player follows.

use crate::model::{AudioSource, WarpMarker};
use crate::tempo::TempoMap;

/// An increasing piecewise linear function that goes on straight beyond its first and last point.
#[derive(Debug, Clone, PartialEq)]
pub struct Curve {
    /// At least one point; both coordinates increase.
    points: Vec<(f64, f64)>,
    before: f64,
    after: f64,
}

impl Curve {
    /// `before` and `after` are the slopes outside the points. Must be positive.
    pub fn new(points: Vec<(f64, f64)>, before: f64, after: f64) -> Self {
        assert!(!points.is_empty());
        Curve { points, before, after }
    }

    pub fn line(from: (f64, f64), slope: f64) -> Self {
        Curve { points: vec![from], before: slope, after: slope }
    }

    /// Realtime safe.
    pub fn at(&self, x: f64) -> f64 {
        let next = self.points.partition_point(|p| p.0 <= x);
        let (from, slope) = self.piece(next);
        from.1 + (x - from.0) * slope
    }

    /// The `x` at which the curve reaches `y`.
    pub fn inverse(&self, y: f64) -> f64 {
        let next = self.points.partition_point(|p| p.1 <= y);
        let (from, slope) = self.piece(next);
        from.0 + (y - from.1) / slope
    }

    /// Starting point and slope of the piece that ends at point `next`.
    fn piece(&self, next: usize) -> ((f64, f64), f64) {
        if next == 0 {
            return (self.points[0], self.before);
        }
        let from = self.points[next - 1];
        match self.points.get(next) {
            Some(to) => (from, (to.1 - from.1) / (to.0 - from.0)),
            None => (from, self.after),
        }
    }

    /// The slope, if it is the same everywhere.
    pub fn constant_slope(&self) -> Option<f64> {
        let same = |slope: f64| (slope - self.after).abs() <= self.after * 1e-9;
        let uniform = same(self.before) && (1..self.points.len()).all(|i| same(self.piece(i).1));
        uniform.then_some(self.after)
    }
}

/// Frames of the material → beats on its own axis. `None` if the clip is not warped.
pub fn warp_curve(source: &AudioSource, sample_rate: f64) -> Option<Curve> {
    let bpm = AudioSource::normalize_warp(source.warp_bpm)?;
    let beats_per_frame = bpm / (60.0 * sample_rate);
    let points: Vec<(f64, f64)> =
        source.markers.iter().map(|m| (m.frame as f64, m.beat)).collect();
    Some(match points[..] {
        [] => Curve::line((0.0, 0.0), beats_per_frame),
        [only] => Curve::line(only, beats_per_frame),
        [a, b, ..] => Curve::new(points, (b.1 - a.1) / (b.0 - a.0), beats_per_frame),
    })
}

/// The material of a clip laid out on the project's timeline.
pub struct ClipTiming<'a> {
    tempo: &'a TempoMap,
    /// Beat at which the clip starts, with frame `offset` of the material.
    start: f64,
    offset: f64,
    rate: f64,
    sample_rate: f64,
    warp: Option<Curve>,
}

impl<'a> ClipTiming<'a> {
    /// `sample_rate` is that of the material.
    pub fn new(source: &AudioSource, sample_rate: f64, start: f64, tempo: &'a TempoMap) -> Self {
        ClipTiming {
            tempo,
            start,
            offset: source.offset_frames as f64,
            rate: AudioSource::normalize_rate(source.rate),
            sample_rate,
            warp: warp_curve(source, sample_rate),
        }
    }

    /// The frame of the material heard on a beat of the project; may lie outside the material.
    pub fn frame_at(&self, beat: f64) -> f64 {
        match &self.warp {
            Some(warp) => {
                warp.inverse(warp.at(self.offset) + (beat - self.start) * self.rate)
            }
            None => {
                let seconds =
                    self.tempo.beats_to_seconds(beat) - self.tempo.beats_to_seconds(self.start);
                self.offset + seconds * self.rate * self.sample_rate
            }
        }
    }

    /// The beat of the project on which a frame of the material is heard.
    pub fn beat_at(&self, frame: f64) -> f64 {
        match &self.warp {
            Some(warp) => self.start + (warp.at(frame) - warp.at(self.offset)) / self.rate,
            None => {
                let seconds = (frame - self.offset) / (self.rate * self.sample_rate);
                self.tempo.seconds_to_beats(self.tempo.beats_to_seconds(self.start) + seconds)
            }
        }
    }

    /// Output frames from the start of the clip → frames of the material, for a clip ending on
    /// beat `end`.
    pub fn playback(&self, end: f64, output_rate: f64) -> Curve {
        let Some(warp) = &self.warp else {
            return Curve::line((0.0, self.offset), self.rate * self.sample_rate / output_rate);
        };
        let begin = self.tempo.beats_to_seconds(self.start);
        let output = |beat: f64| (self.tempo.beats_to_seconds(beat) - begin) * output_rate;
        let inside = |beat: &f64| *beat > self.start + 1e-6 && *beat < end - 1e-6;
        let mut beats: Vec<f64> = self.tempo.segments().iter().map(|s| s.start_beat).collect();
        beats.extend(warp.points.iter().map(|p| self.beat_at(p.0)));
        beats.retain(inside);
        beats.sort_by(f64::total_cmp);
        beats.dedup_by(|a, b| *a - *b < 1e-6);

        // Speed at both ends: material frames per output frame around that beat.
        let speed = |a: f64, b: f64| (self.frame_at(b) - self.frame_at(a)) / (output(b) - output(a));
        let first = beats.first().copied().unwrap_or(end).max(self.start + 1e-3);
        let last = beats.last().copied().unwrap_or(self.start);
        let before = speed(self.start, first);
        let after = speed(last, end.max(last + 1e-3));
        let mut points = vec![(0.0, self.offset)];
        points.extend(beats.iter().map(|beat| (output(*beat), self.frame_at(*beat))));
        Curve::new(points, before, after)
    }

    /// How long the material up to frame `end` lasts, in beats.
    ///
    /// Frames are whole numbers, so a loop cut to the grid is up to a frame off it; such lengths
    /// are put back on the grid, or the error would add up with every repetition.
    pub fn length_to(&self, end: f64) -> f64 {
        let beats = self.beat_at(end) - self.start;
        let frame = (self.beat_at(end) - self.beat_at(end - 1.0)).abs();
        let grid = (beats * 16.0).round() / 16.0;
        if self.warp.is_some() && grid > 0.0 && (grid - beats).abs() <= 1.5 * frame {
            grid
        } else {
            beats
        }
    }
}

/// One run through the material of a clip, heard from beat `from` to beat `to`.
pub struct Pass<'a> {
    pub from: f64,
    pub to: f64,
    pub timing: ClipTiming<'a>,
}

/// More repetitions than this within one clip are not played.
const MAX_REPEATS: usize = 4096;

/// The runs through the material that make up a clip lasting from beat `start` to beat `until`.
///
/// `end` is the frame after the last one played, see [`played`].
pub fn passes<'a>(
    source: &AudioSource,
    (end, sample_rate): (u64, f64),
    (start, until): (f64, f64),
    tempo: &'a TempoMap,
) -> Vec<Pass<'a>> {
    let mut pass = source.clone();
    let mut passes = Vec::new();
    let mut from = start;
    while from < until - 1e-9 && passes.len() < MAX_REPEATS {
        let timing = ClipTiming::new(&pass, sample_rate, from, tempo);
        let next = from + timing.length_to(end as f64);
        let repeats = source.repeat && next > from + 1e-3;
        passes.push(Pass { from, to: if repeats { next.min(until) } else { until }, timing });
        if !repeats {
            break;
        }
        from = next;
        pass.offset_frames = loop_start(source, end);
    }
    passes
}

/// First frame a clip plays, and the one after its last, of material with `total` frames.
pub fn played(source: &AudioSource, total: u64) -> (u64, u64) {
    let offset = source.offset_frames.min(total);
    (offset, offset + source.frames.unwrap_or(total - offset).min(total - offset))
}

/// Frame from which repetitions of a clip ending at frame `end` play.
pub fn loop_start(source: &AudioSource, end: u64) -> u64 {
    source.loop_frame.filter(|frame| *frame < end).unwrap_or(source.offset_frames)
}

/// The frame heard on `beat` in a clip that starts on beat `start`, and how the clip goes on from
/// there: `source` with its window moved to that frame. `None` past the end of the material.
///
/// `total` is the length of the material in frames, `sample_rate` its rate.
pub fn continue_from(
    source: &AudioSource,
    (total, sample_rate): (u64, f64),
    start: f64,
    beat: f64,
    tempo: &TempoMap,
) -> Option<AudioSource> {
    let (_, end) = played(source, total);
    let again = loop_start(source, end);
    let from = |offset_frames: u64| AudioSource {
        offset_frames,
        frames: Some(end - offset_frames),
        loop_frame: source.repeat.then_some(again),
        ..source.clone()
    };
    let mut pass = source.clone();
    let mut at = start;
    // The bound only matters for absurdly short loops.
    for _ in 0..100_000 {
        let timing = ClipTiming::new(&pass, sample_rate, at, tempo);
        let next = at + timing.length_to(end as f64);
        if beat < next - 1e-9 {
            let frame = timing.frame_at(beat).round().max(0.0) as u64;
            return (frame < end).then(|| from(frame));
        }
        if !source.repeat || next <= at + 1e-3 {
            return None;
        }
        pass.offset_frames = again;
        at = next;
    }
    None
}

// ---- Edits of a source, as the sample editor makes them (`src/utils/warp.ts` mirrors these) ----

/// Changes the tempo of the material as a whole: markers keep their proportions.
pub fn with_tempo(source: &AudioSource, bpm: f64) -> AudioSource {
    let bpm = AudioSource::normalize_warp(Some(bpm)).unwrap_or(120.0);
    let factor = source.warp_bpm.map_or(1.0, |old| bpm / old);
    let markers =
        source.markers.iter().map(|m| WarpMarker { beat: m.beat * factor, ..*m }).collect();
    AudioSource { warp_bpm: Some(bpm), markers, ..source.clone() }
}

/// Mirrors the window and the markers of a source, for playing it the other way round.
pub fn reversed_source(source: &AudioSource, total: u64, sample_rate: f64) -> AudioSource {
    let (offset, end) = played(source, total);
    let mut out = AudioSource {
        reverse: !source.reverse,
        offset_frames: total - end,
        frames: Some(end - offset),
        loop_frame: None,
        ..source.clone()
    };
    if let Some(warp) = warp_curve(source, sample_rate) {
        let origin = [WarpMarker { frame: 0, beat: 0.0 }];
        let markers = if source.markers.is_empty() { &origin[..] } else { &source.markers };
        out.markers = markers
            .iter()
            .rev()
            .map(|m| WarpMarker { frame: total.saturating_sub(m.frame), beat: -m.beat })
            .collect();
        out.warp_bpm = Some(warp.before * 60.0 * sample_rate);
    }
    out
}

/// Pins every one of `hits` (in the direction of playback) to the nearest multiple of `grid`
/// beats, and `end`, where the clip stops, to the beat it is on: a loop keeps its length even if
/// its last hits move.
pub fn quantized_markers(
    hits: &[u64],
    end: u64,
    warp: &Curve,
    grid: f64,
    sample_rate: f64,
) -> Vec<WarpMarker> {
    let mut markers: Vec<WarpMarker> = Vec::new();
    for &frame in hits {
        let exact = warp.at(frame as f64);
        let beat = (exact / grid).round() * grid;
        if let Some(last) = markers.last().filter(|last| beat <= last.beat) {
            // Two hits for one place: the nearer one gets it.
            if (warp.at(last.frame as f64) - beat).abs() <= (exact - beat).abs() {
                continue;
            }
            markers.pop();
        }
        // Leave out what would mean playing more than eight times slower or faster.
        if let Some(before) = markers.last() {
            let speed = (beat - before.beat) / (exact - warp.at(before.frame as f64));
            let apart = frame.saturating_sub(before.frame) as f64;
            if !(1.0 / 8.0..=8.0).contains(&speed) || apart < sample_rate * 0.01 {
                continue;
            }
        }
        markers.push(WarpMarker { frame, beat });
    }
    let last = WarpMarker { frame: end, beat: warp.at(end as f64) };
    let too_close = |m: &WarpMarker| {
        let speed = (last.beat - m.beat) / (last.beat - warp.at(m.frame as f64));
        !(1.0 / 8.0..=8.0).contains(&speed) || (end as f64 - m.frame as f64) < sample_rate * 0.01
    };
    while markers.last().is_some_and(too_close) {
        markers.pop();
    }
    if !markers.is_empty() {
        markers.push(last);
    }
    markers
}

/// Replaces the markers of a warped source. Start, end and loop point stay on the beats they are
/// on, so that the clip keeps its place on the grid while the material moves underneath.
pub fn with_markers(
    source: &AudioSource,
    markers: Vec<WarpMarker>,
    total: u64,
    sample_rate: f64,
) -> AudioSource {
    let mut next = AudioSource { markers, ..source.clone() };
    let curves = (warp_curve(source, sample_rate), warp_curve(&next, sample_rate));
    if let (Some(before), Some(after)) = curves {
        let keep = |frame: u64| {
            after.inverse(before.at(frame as f64)).round().clamp(0.0, total as f64) as u64
        };
        let (offset, end) = played(source, total);
        let end = keep(end).max(1);
        next.offset_frames = keep(offset).min(end - 1);
        next.frames = Some(end - next.offset_frames);
        next.loop_frame = source.loop_frame.map(|frame| keep(frame).min(end - 1));
    }
    next
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Transport;

    const SR: f64 = 48_000.0;

    fn tempo(bpm: f64) -> TempoMap {
        TempoMap::from_transport(&Transport { tempo: bpm, ..Default::default() })
    }

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-6, "{a} != {b}");
    }

    #[test]
    fn a_curve_and_its_inverse_agree_everywhere() {
        let curve = Curve::new(vec![(0.0, 10.0), (4.0, 12.0), (5.0, 20.0)], 1.0, 3.0);
        for (x, y) in [(-2.0, 8.0), (0.0, 10.0), (2.0, 11.0), (4.5, 16.0), (7.0, 26.0)] {
            close(curve.at(x), y);
            close(curve.inverse(y), x);
        }
        assert_eq!(curve.constant_slope(), None);
        assert_eq!(Curve::line((1.0, 1.0), 2.0).constant_slope(), Some(2.0));
    }

    #[test]
    fn unwarped_material_keeps_its_speed_whatever_the_tempo() {
        let source = AudioSource { offset_frames: 1_000, ..Default::default() };
        for bpm in [60.0, 173.0] {
            let map = tempo(bpm);
            let timing = ClipTiming::new(&source, SR, 4.0, &map);
            close(timing.playback(8.0, 96_000.0).at(960.0), 1_480.0);
            close(timing.beat_at(timing.frame_at(6.5)), 6.5);
        }
    }

    #[test]
    fn warped_material_follows_the_tempo_through_a_change() {
        // Material at 120 BPM; the project slows from 120 to 60 on beat 2.
        let source = AudioSource { warp_bpm: Some(120.0), ..Default::default() };
        let transport = Transport {
            tempo: 120.0,
            keyframes: vec![crate::model::Keyframe {
                beat: 2.0,
                tempo: 60.0,
                time_sig_num: 4,
                time_sig_den: 4,
            }],
            ..Default::default()
        };
        let map = TempoMap::from_transport(&transport);
        let play = ClipTiming::new(&source, SR, 0.0, &map).playback(8.0, SR);
        close(play.at(24_000.0), 24_000.0); // beat 1
        close(play.at(48_000.0), 48_000.0); // beat 2
        close(play.at(96_000.0), 72_000.0); // beat 3, half as fast
        close(play.at(144_000.0), 96_000.0); // beat 4
    }

    #[test]
    fn markers_land_on_their_beats() {
        let marker = |frame, beat| WarpMarker { frame, beat };
        // The second hit was played late: it is at 0.6 s but belongs on beat 1 (0.5 s).
        let source = AudioSource {
            warp_bpm: Some(120.0),
            markers: vec![marker(0, 0.0), marker(28_800, 1.0), marker(48_000, 2.0)],
            ..Default::default()
        };
        let map = tempo(120.0);
        let play = ClipTiming::new(&source, SR, 0.0, &map).playback(4.0, SR);
        close(play.at(24_000.0), 28_800.0);
        close(play.at(48_000.0), 48_000.0);
        close(play.at(72_000.0), 72_000.0);
    }

    #[test]
    fn moving_the_start_does_not_move_the_markers() {
        let source = AudioSource {
            offset_frames: 24_000,
            warp_bpm: Some(60.0),
            markers: vec![WarpMarker { frame: 48_000, beat: 1.0 }],
            ..Default::default()
        };
        let map = tempo(120.0);
        let timing = ClipTiming::new(&source, SR, 8.0, &map);
        close(timing.beat_at(48_000.0), 8.5);
    }

    #[test]
    fn a_loop_cut_to_whole_frames_lasts_whole_beats() {
        // 4 beats at 133 BPM are 86616.54 frames.
        let source = AudioSource { warp_bpm: Some(133.0), ..Default::default() };
        let map = tempo(90.0);
        let timing = ClipTiming::new(&source, SR, 0.0, &map);
        assert_eq!(timing.length_to(86_617.0), 4.0);
        assert!((timing.length_to(87_000.0) - 4.0).abs() > 0.01);
    }

    #[test]
    fn a_repeated_clip_continues_inside_its_loop() {
        // 4 beats from frame 48 000, then beats 1 to 4 (from frame 72 000) over and over.
        let source = AudioSource {
            offset_frames: 48_000,
            frames: Some(96_000),
            loop_frame: Some(72_000),
            warp_bpm: Some(120.0),
            repeat: true,
            ..Default::default()
        };
        let map = tempo(90.0);
        let go = |source: &AudioSource, beat| continue_from(source, (200_000, SR), 8.0, beat, &map);
        for (beat, frame) in [(8.0, 48_000), (10.0, 96_000), (12.0, 72_000), (14.5, 132_000), (15.0, 72_000)] {
            let rest = go(&source, beat).unwrap();
            assert_eq!(rest.offset_frames, frame, "beat {beat}");
            assert_eq!(rest.frames, Some(144_000 - frame));
            assert_eq!(rest.loop_frame, Some(72_000));
        }
        let once = AudioSource { repeat: false, ..source };
        assert_eq!(go(&once, 11.0).unwrap().loop_frame, None);
        assert_eq!(go(&once, 12.0), None);
    }
}
