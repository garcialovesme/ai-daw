//! An instrument made from one audio file: play it on the keys, or a slice of it on each key.

use std::sync::Arc;

use ai_daw_plugin_api::{
    IoLayout, MidiEvent, NoteExpressionSupport, ParamId, ParamInfo, Plugin, PluginCapabilities,
    PluginDescriptor, PluginError, PluginKind, ProcessContext, TimedMidiEvent,
};

/// Plug-in ids of samplers are this, followed by the path of the file.
pub const ID_PREFIX: &str = "sampler:";
/// The key of the first slice.
pub const FIRST_SLICE_KEY: u8 = 36;

/// Decoded material, ready to be shared between instances.
#[derive(Debug, Clone)]
pub struct Sample {
    /// Interleaved.
    pub samples: Arc<[f32]>,
    pub channels: usize,
    pub sample_rate: f64,
    /// Frames at which something is struck, in order.
    pub hits: Arc<[u64]>,
}

impl Sample {
    pub fn empty() -> Self {
        Sample { samples: Arc::from([]), channels: 1, sample_rate: 48_000.0, hits: Arc::from([]) }
    }

    fn frames(&self) -> i64 {
        (self.samples.len() / self.channels.max(1)) as i64
    }

    fn frame(&self, index: i64) -> [f32; 2] {
        if index < 0 || index >= self.frames() {
            return [0.0; 2];
        }
        let at = index as usize * self.channels;
        let left = self.samples[at];
        [left, if self.channels > 1 { self.samples[at + 1] } else { left }]
    }

    /// Between frames, on a cubic through the four around the position.
    fn at(&self, position: f64) -> [f32; 2] {
        let base = position.floor();
        let t = (position - base) as f32;
        let i = base as i64;
        if t == 0.0 {
            return self.frame(i);
        }
        let around = [self.frame(i - 1), self.frame(i), self.frame(i + 1), self.frame(i + 2)];
        std::array::from_fn(|c| {
            let [a, b, d, e] = around.map(|frame| frame[c]);
            let slope = 0.5 * (d - a);
            let square = a - 2.5 * b + 2.0 * d - 0.5 * e;
            let cube = 0.5 * (e - a) + 1.5 * (b - d);
            ((cube * t + square) * t + slope) * t + b
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum P {
    Mode,
    Start,
    End,
    Loop,
    LoopStart,
    Root,
    Transpose,
    Detune,
    Attack,
    Decay,
    Sustain,
    Release,
    Cutoff,
    Resonance,
    Velocity,
    Gain,
    Voices,
    Reverse,
    Slices,
}

const COUNT: usize = P::Slices as usize + 1;

struct Spec {
    param: P,
    id: &'static str,
    name: &'static str,
    range: (f32, f32),
    default: f32,
    unit: &'static str,
    /// Whole numbers only.
    stepped: bool,
}

const fn knob(
    param: P,
    id: &'static str,
    name: &'static str,
    range: (f32, f32),
    default: f32,
    unit: &'static str,
) -> Spec {
    Spec { param, id, name, range, default, unit, stepped: false }
}

const fn steps(
    param: P,
    id: &'static str,
    name: &'static str,
    range: (f32, f32),
    default: f32,
    unit: &'static str,
) -> Spec {
    Spec { param, id, name, range, default, unit, stepped: true }
}

/// In the order of `P`.
const SPECS: [Spec; COUNT] = [
    steps(P::Mode, "mode", "Mode", (0.0, 2.0), 0.0, ""),
    knob(P::Start, "start", "Start", (0.0, 1.0), 0.0, ""),
    knob(P::End, "end", "End", (0.0, 1.0), 1.0, ""),
    steps(P::Loop, "loop", "Loop", (0.0, 1.0), 0.0, ""),
    knob(P::LoopStart, "loopStart", "Loop start", (0.0, 1.0), 0.0, ""),
    steps(P::Root, "root", "Root key", (0.0, 127.0), 60.0, ""),
    steps(P::Transpose, "transpose", "Transpose", (-48.0, 48.0), 0.0, "st"),
    knob(P::Detune, "detune", "Detune", (-50.0, 50.0), 0.0, "ct"),
    knob(P::Attack, "attack", "Attack", (0.0, 5.0), 0.0, "s"),
    knob(P::Decay, "decay", "Decay", (0.005, 10.0), 0.6, "s"),
    knob(P::Sustain, "sustain", "Sustain", (0.0, 1.0), 1.0, ""),
    knob(P::Release, "release", "Release", (0.003, 10.0), 0.05, "s"),
    knob(P::Cutoff, "cutoff", "Cutoff", (0.0, 1.0), 1.0, ""),
    knob(P::Resonance, "resonance", "Resonance", (0.0, 1.0), 0.0, ""),
    knob(P::Velocity, "velocity", "Velocity", (0.0, 1.0), 0.6, ""),
    knob(P::Gain, "gain", "Gain", (-36.0, 24.0), 0.0, "dB"),
    steps(P::Voices, "voices", "Voices", (1.0, 32.0), 16.0, ""),
    steps(P::Reverse, "reverse", "Reverse", (0.0, 1.0), 0.0, ""),
    // 0 = one slice per hit, otherwise this many equal parts.
    steps(P::Slices, "slices", "Slices", (0.0, 64.0), 0.0, ""),
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Sounds while the key is held.
    Classic,
    /// Plays through once started.
    OneShot,
    /// Every key plays another part.
    Slice,
}

/// Hits closer than this to the start of the played part do not make a slice of their own.
const MIN_SLICE_SECONDS: f64 = 0.01;

/// Bounds of slice `index` of the part of `sample` from `start` to `end` (frames).
fn slice_bounds(
    sample: &Sample,
    (start, end): (f64, f64),
    parts: usize,
    index: usize,
) -> Option<(f64, f64)> {
    if parts > 0 {
        let length = (end - start) / parts as f64;
        let edge = |i: usize| (start + length * i as f64).round();
        return (index < parts).then(|| (edge(index), edge(index + 1)));
    }
    let first = start + MIN_SLICE_SECONDS * sample.sample_rate;
    let skipped = sample.hits.partition_point(|hit| (*hit as f64) < first);
    let hit = |i: usize| {
        sample.hits.get(skipped + i).map(|hit| *hit as f64).filter(|hit| *hit < end)
    };
    let from = if index == 0 { start } else { hit(index - 1)? };
    Some((from, hit(index).unwrap_or(end)))
}

/// Bounds of all slices, in frames: what a sampler with these settings plays from
/// [`FIRST_SLICE_KEY`] up. `start` and `end` are fractions of the file.
pub fn slices(sample: &Sample, start: f32, end: f32, parts: usize) -> Vec<(u64, u64)> {
    let total = sample.frames() as f64;
    let part = (start as f64 * total, end as f64 * total);
    (0..128 - FIRST_SLICE_KEY as usize)
        .map_while(|i| slice_bounds(sample, part, parts, i))
        .map(|(from, to)| (from as u64, to as u64))
        .collect()
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Idle,
    Attack,
    Decay,
    /// Falling to silence by this factor per output frame.
    Release(f32),
}

#[derive(Clone, Copy)]
struct Voice {
    stage: Stage,
    level: f32,
    note: u8,
    channel: u8,
    /// The key was let go while the pedal was down.
    held_by_pedal: bool,
    /// Order in which voices were started.
    age: u64,
    gain: f32,
    /// Volume and pitch set for this note alone.
    volume: f32,
    cents: f32,
    /// Played part, in frames of the material, and how far into it the voice is.
    from: f64,
    to: f64,
    position: f64,
    /// Distance from the root key, in semitones.
    pitch: f64,
    /// Integrators of the filter, per side.
    filter: [[f32; 2]; 2],
}

impl Voice {
    const IDLE: Voice = Voice {
        stage: Stage::Idle,
        level: 0.0,
        note: 0,
        channel: 0,
        held_by_pedal: false,
        age: 0,
        gain: 0.0,
        volume: 1.0,
        cents: 0.0,
        from: 0.0,
        to: 0.0,
        position: 0.0,
        pitch: 0.0,
        filter: [[0.0; 2]; 2],
    };

    fn is_held(&self) -> bool {
        matches!(self.stage, Stage::Attack | Stage::Decay)
    }
}

/// More than can be asked for, so that voices making way can still fade out.
const SLOTS: usize = 40;
/// Fade of a voice that has to make way, in seconds.
const STEAL_SECONDS: f32 = 0.004;
/// Fade before the end of the part, in seconds of output, and longest crossfade of a loop.
const TAIL_SECONDS: f64 = 0.002;
const LOOP_FADE_SECONDS: f64 = 0.01;
/// Frames between updates of pitch and filter.
const CONTROL: usize = 32;

pub struct Sampler {
    id: String,
    name: String,
    sample: Sample,
    values: [f32; COUNT],
    voices: [Voice; SLOTS],
    started: u64,
    sample_rate: f64,
    /// Pitch bend per channel, in cents, and the sustain pedal.
    bend: [f32; 16],
    pedal: [bool; 16],
    /// Smoothed, so that turning the knob does not click.
    cutoff: f32,
}

impl Sampler {
    pub fn new(id: impl Into<String>, name: impl Into<String>, sample: Sample) -> Self {
        Sampler {
            id: id.into(),
            name: name.into(),
            sample,
            values: std::array::from_fn(|i| SPECS[i].default),
            voices: [Voice::IDLE; SLOTS],
            started: 0,
            sample_rate: 48_000.0,
            bend: [0.0; 16],
            pedal: [false; 16],
            cutoff: 1.0,
        }
    }

    fn value(&self, param: P) -> f32 {
        self.values[param as usize]
    }

    fn mode(&self) -> Mode {
        match self.value(P::Mode) as u8 {
            0 => Mode::Classic,
            1 => Mode::OneShot,
            _ => Mode::Slice,
        }
    }

    /// The played part of the file, in frames.
    fn part(&self) -> (f64, f64) {
        let total = self.sample.frames() as f64;
        let start = (self.value(P::Start) as f64 * total).round();
        let end = (self.value(P::End) as f64 * total).round();
        (start.min(end), end.max(start))
    }

    /// Factor per output frame that falls to a thousandth in `seconds`.
    fn falling(&self, seconds: f32) -> f32 {
        (-6.9 / (seconds as f64 * self.sample_rate).max(1.0)).exp() as f32
    }

    fn note_on(&mut self, note: u8, velocity: u8, channel: u8) {
        let mode = self.mode();
        let part = self.part();
        let transpose = (self.value(P::Transpose) + self.value(P::Detune) / 100.0) as f64;
        let (bounds, pitch) = if mode == Mode::Slice {
            let Some(index) = note.checked_sub(FIRST_SLICE_KEY) else { return };
            let parts = self.value(P::Slices) as usize;
            let bounds = slice_bounds(&self.sample, part, parts, index as usize);
            let Some(bounds) = bounds else { return };
            (bounds, 0.0)
        } else {
            (part, (note as f32 - self.value(P::Root)) as f64)
        };
        if bounds.1 - bounds.0 < 1.0 {
            return;
        }

        // One slice at a time, like a record being cut; otherwise as many as allowed.
        let limit = if mode == Mode::Slice { 1 } else { self.value(P::Voices) as usize };
        let steal = Stage::Release(self.falling(STEAL_SECONDS));
        let counts = |voice: &&mut Voice| voice.stage != Stage::Idle && voice.stage != steal;
        for _ in limit..=self.voices.iter_mut().filter(counts).count() {
            let oldest =
                self.voices.iter_mut().filter(counts).min_by_key(|v| (v.is_held(), v.age));
            if let Some(voice) = oldest {
                voice.stage = steal;
            }
        }

        let hardness = velocity as f32 / 127.0;
        let gain = 1.0 - self.value(P::Velocity) * (1.0 - hardness * hardness);
        self.started += 1;
        let slot = self.voices.iter_mut().min_by_key(|v| (v.stage != Stage::Idle, v.age));
        let Some(voice) = slot else { return };
        *voice = Voice {
            stage: Stage::Attack,
            note,
            channel,
            age: self.started,
            gain,
            from: bounds.0,
            to: bounds.1,
            pitch: pitch + transpose,
            ..Voice::IDLE
        };
    }

    fn release(&mut self, matches: impl Fn(&Voice) -> bool) {
        let release = Stage::Release(self.falling(self.value(P::Release)));
        for voice in self.voices.iter_mut().filter(|v| v.is_held() && matches(v)) {
            voice.stage = release;
        }
    }

    fn handle(&mut self, event: MidiEvent, channel: u8) {
        let channel = channel & 15;
        let own = |voice: &Voice, note: u8| voice.note == note && voice.channel == channel;
        match event {
            MidiEvent::NoteOn { note, velocity } if velocity > 0 => {
                self.note_on(note, velocity, channel)
            }
            MidiEvent::NoteOn { note, .. } | MidiEvent::NoteOff { note } => {
                if self.mode() != Mode::Classic {
                    return;
                }
                if self.pedal[channel as usize] {
                    for voice in self.voices.iter_mut().filter(|v| own(v, note)) {
                        voice.held_by_pedal = true;
                    }
                } else {
                    self.release(|v| own(v, note));
                }
            }
            MidiEvent::ControlChange { controller: 64, value } => {
                let down = value >= 64;
                self.pedal[channel as usize] = down;
                if !down {
                    self.release(|v| v.channel == channel && v.held_by_pedal);
                }
            }
            MidiEvent::ControlChange { controller: 120 | 123, .. } => {
                self.release(|v| v.channel == channel)
            }
            MidiEvent::PitchBend { cents } => self.bend[channel as usize] = cents as f32,
            MidiEvent::NotePitch { note, cents } => {
                for voice in self.voices.iter_mut().filter(|v| v.is_held() && own(v, note)) {
                    voice.cents = cents as f32;
                }
            }
            MidiEvent::NoteVolume { note, value } => {
                for voice in self.voices.iter_mut().filter(|v| v.is_held() && own(v, note)) {
                    voice.volume = value as f32 / 127.0;
                }
            }
            _ => {}
        }
    }

    /// Adds all voices to a stretch of output during which nothing changes.
    fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        self.cutoff += (self.value(P::Cutoff) - self.cutoff) * 0.2;
        let filter = (self.cutoff < 0.999)
            .then(|| Filter::new(self.cutoff, self.value(P::Resonance), self.sample_rate));
        let gain = 10f32.powf(self.value(P::Gain) / 20.0);
        let attack = 1.0 / (self.value(P::Attack) as f64 * self.sample_rate).max(1.0) as f32;
        let decay = self.falling(self.value(P::Decay));
        let sustain = self.value(P::Sustain);
        let reverse = self.value(P::Reverse) >= 0.5;
        let looping = self.mode() == Mode::Classic && self.value(P::Loop) >= 0.5;
        let total = self.sample.frames() as f64;
        let loop_start = (self.value(P::LoopStart) as f64 * total).round();
        let speed = self.sample.sample_rate / self.sample_rate;
        let sample = &self.sample;

        for voice in self.voices.iter_mut().filter(|v| v.stage != Stage::Idle) {
            let cents = self.bend[voice.channel as usize] + voice.cents;
            let step = speed * ((voice.pitch + cents as f64 / 100.0) / 12.0).exp2();
            let gain = gain * voice.gain * voice.volume;
            let repeat = voice.to - loop_start.clamp(voice.from, voice.to);
            let looping = looping && repeat >= 16.0;
            let fade = (LOOP_FADE_SECONDS * sample.sample_rate)
                .min(repeat / 2.0)
                .min(voice.to - repeat - voice.from);
            let tail = TAIL_SECONDS * self.sample_rate * step;
            // Backwards, the part is what it was; only the way through it changes.
            let mirror = voice.from + voice.to - 1.0;
            let read = |frame: f64| sample.at(if reverse { mirror - frame } else { frame });
            for (l, r) in left.iter_mut().zip(right.iter_mut()) {
                let mut frame = voice.from + voice.position;
                if looping && frame >= voice.to {
                    voice.position -= repeat;
                    frame -= repeat;
                } else if frame >= voice.to {
                    voice.stage = Stage::Idle;
                    break;
                }
                let mut out = read(frame);
                let left_over = voice.to - frame;
                if looping {
                    if left_over < fade {
                        let part = (1.0 - left_over / fade) as f32;
                        let again = read(frame - repeat);
                        out = std::array::from_fn(|c| out[c] + (again[c] - out[c]) * part);
                    }
                } else if left_over < tail && voice.to < total {
                    // Cut in the middle of a sound. The end of the file needs no fade.
                    out = out.map(|x| x * (left_over / tail) as f32);
                }

                match voice.stage {
                    Stage::Attack => {
                        voice.level += attack;
                        if voice.level >= 1.0 {
                            voice.level = 1.0;
                            voice.stage = Stage::Decay;
                        }
                    }
                    Stage::Decay => voice.level = sustain + (voice.level - sustain) * decay,
                    Stage::Release(factor) => {
                        voice.level *= factor;
                        if voice.level < 1e-4 {
                            voice.stage = Stage::Idle;
                            break;
                        }
                    }
                    Stage::Idle => {}
                }
                if let Some(filter) = &filter {
                    out = std::array::from_fn(|c| filter.run(out[c], &mut voice.filter[c]));
                }
                *l += out[0] * gain * voice.level;
                *r += out[1] * gain * voice.level;
                voice.position += step;
            }
        }
    }
}

/// A low-pass state variable filter with its integrators solved together, stable at any setting.
struct Filter {
    a1: f32,
    a2: f32,
    a3: f32,
}

impl Filter {
    /// `cutoff` runs from 20 Hz (0) to 20 kHz (1).
    fn new(cutoff: f32, resonance: f32, sample_rate: f64) -> Self {
        let hertz = (20.0 * 1_000f64.powf(cutoff as f64)).min(sample_rate * 0.45);
        let g = (std::f64::consts::PI * hertz / sample_rate).tan() as f32;
        let k = 1.42 - 1.36 * resonance;
        let a1 = 1.0 / (1.0 + g * (g + k));
        Filter { a1, a2: g * a1, a3: g * g * a1 }
    }

    fn run(&self, x: f32, state: &mut [f32; 2]) -> f32 {
        let v3 = x - state[1];
        let v1 = self.a1 * state[0] + self.a2 * v3;
        let v2 = state[1] + self.a2 * state[0] + self.a3 * v3;
        *state = [2.0 * v1 - state[0], 2.0 * v2 - state[1]];
        v2
    }
}

impl Plugin for Sampler {
    fn descriptor(&self) -> PluginDescriptor {
        PluginDescriptor {
            id: self.id.clone(),
            name: self.name.clone(),
            kind: PluginKind::Instrument,
            io: IoLayout { inputs: 0, outputs: 2 },
            capabilities: PluginCapabilities {
                midi_input: true,
                channel_pitch_bend: true,
                per_note_channel: true,
                note_expression: NoteExpressionSupport {
                    volume: true,
                    tuning: true,
                    ..Default::default()
                },
                ..Default::default()
            },
        }
    }

    fn params(&self) -> Vec<ParamInfo> {
        SPECS
            .iter()
            .map(|spec| ParamInfo {
                unit: (!spec.unit.is_empty()).then(|| spec.unit.to_string()),
                step_count: spec.stepped.then(|| (spec.range.1 - spec.range.0) as u32),
                ..ParamInfo::basic(spec.id, spec.name, spec.range.0, spec.range.1, spec.default, true)
            })
            .collect()
    }

    fn get_param(&self, id: &ParamId) -> Option<f32> {
        SPECS.iter().find(|spec| spec.id == id.0).map(|spec| self.value(spec.param))
    }

    fn set_param(&mut self, id: &ParamId, value: f32) {
        let Some(spec) = SPECS.iter().find(|spec| spec.id == id.0) else { return };
        if value.is_finite() {
            let value = value.clamp(spec.range.0, spec.range.1);
            self.values[spec.param as usize] = if spec.stepped { value.round() } else { value };
        }
    }

    fn prepare(&mut self, sample_rate: f64, _block_size: usize) {
        self.sample_rate = sample_rate.max(1.0);
        self.reset();
    }

    fn reset(&mut self) {
        self.voices = [Voice::IDLE; SLOTS];
        self.bend = [0.0; 16];
        self.pedal = [false; 16];
        self.cutoff = self.value(P::Cutoff);
    }

    fn process(&mut self, _: &ProcessContext, audio: &mut [&mut [f32]], events: &[TimedMidiEvent]) {
        let [left, right, ..] = audio else { return };
        left.fill(0.0);
        right.fill(0.0);
        let frames = left.len().min(right.len());
        // Notes played by hand are appended to the block with frame 0, out of order.
        for event in events.iter().filter(|e| e.frame == 0) {
            self.handle(event.event, event.channel);
        }
        let mut later = events.iter().filter(|e| e.frame > 0).peekable();
        let mut at = 0;
        while at < frames {
            while let Some(event) = later.next_if(|e| e.frame as usize <= at) {
                self.handle(event.event, event.channel);
            }
            let event = later.peek().map_or(frames, |e| (e.frame as usize).min(frames));
            let to = event.min(at + CONTROL);
            self.render(&mut left[at..to], &mut right[at..to]);
            at = to;
        }
        for event in later {
            self.handle(event.event, event.channel);
        }
    }

    /// Everything there is to save is a parameter, and those are kept by the project.
    fn save_state(&self) -> Vec<u8> {
        Vec::new()
    }

    fn load_state(&mut self, _: &[u8]) -> Result<(), PluginError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f64 = 48_000.0;

    /// A ramp, so that every sample tells which frame it came from.
    fn ramp(frames: usize, hits: &[u64]) -> Sample {
        Sample {
            samples: (0..frames).map(|i| i as f32 / 100_000.0).collect(),
            channels: 1,
            sample_rate: SR,
            hits: hits.into(),
        }
    }

    fn sampler(sample: Sample, values: &[(&str, f32)]) -> Sampler {
        let mut sampler = Sampler::new("sampler:x", "x", sample);
        for (id, value) in values.iter().chain(&[("velocity", 0.0)]) {
            sampler.set_param(&ParamId::from(*id), *value);
        }
        sampler.prepare(SR, 256);
        sampler
    }

    fn on(frame: u32, note: u8) -> TimedMidiEvent {
        TimedMidiEvent { frame, channel: 0, event: MidiEvent::NoteOn { note, velocity: 127 } }
    }

    fn off(frame: u32, note: u8) -> TimedMidiEvent {
        TimedMidiEvent { frame, channel: 0, event: MidiEvent::NoteOff { note } }
    }

    fn play(sampler: &mut Sampler, frames: usize, events: &[TimedMidiEvent]) -> Vec<f32> {
        let (mut left, mut right) = (vec![0.0; frames], vec![0.0; frames]);
        sampler.process(&ProcessContext::default(), &mut [&mut left, &mut right], events);
        left
    }

    fn frame_of(value: f32) -> f32 {
        value * 100_000.0
    }

    #[test]
    fn the_root_key_plays_the_file_as_it_is_from_the_exact_frame() {
        let mut s = sampler(ramp(10_000, &[]), &[]);
        let out = play(&mut s, 2_000, &[on(100, 60)]);
        assert!(out[..100].iter().all(|x| *x == 0.0));
        for i in 100..2_000 {
            assert!((frame_of(out[i]) - (i - 100) as f32).abs() < 0.01, "{i}");
        }
    }

    #[test]
    fn an_octave_up_plays_twice_as_fast_and_stops_at_the_end() {
        let mut s = sampler(ramp(10_000, &[]), &[]);
        let out = play(&mut s, 6_000, &[on(0, 72)]);
        assert!((frame_of(out[1_000]) - 2_000.0).abs() < 0.1);
        assert!(out[5_000..].iter().all(|x| *x == 0.0));
    }

    #[test]
    fn letting_go_ends_classic_but_not_one_shot() {
        for (mode, sounds) in [(0.0, false), (1.0, true)] {
            let mut s = sampler(ramp(20_000, &[]), &[("mode", mode), ("release", 0.01)]);
            let out = play(&mut s, 8_000, &[on(0, 60), off(2_000, 60)]);
            assert_eq!(out[4_000] != 0.0, sounds);
        }
    }

    #[test]
    fn a_loop_goes_on_without_a_step() {
        let period = 100.0;
        let sample = Sample {
            samples: (0..10_000)
                .map(|i| (i as f64 / period * std::f64::consts::TAU).sin() as f32)
                .collect(),
            ..ramp(0, &[])
        };
        let mut s = sampler(sample, &[("loop", 1.0), ("loopStart", 0.5)]);
        let out = play(&mut s, 48_000, &[on(0, 60)]);
        let steepest = (std::f64::consts::TAU / period) as f32;
        assert!(out.windows(2).all(|w| (w[1] - w[0]).abs() < steepest * 1.05));
        assert!(out[47_000..].iter().any(|x| *x > 0.99));
    }

    #[test]
    fn keys_play_slices_and_cut_each_other() {
        let sample = ramp(40_000, &[16, 10_000, 20_000, 30_000]);
        assert_eq!(
            slices(&sample, 0.0, 1.0, 0),
            [(0, 10_000), (10_000, 20_000), (20_000, 30_000), (30_000, 40_000)]
        );
        assert_eq!(slices(&sample, 0.5, 1.0, 2), [(20_000, 30_000), (30_000, 40_000)]);
        let mut s = sampler(sample, &[("mode", 2.0)]);
        let out = play(&mut s, 6_000, &[on(0, 38), off(10, 38), on(3_000, 37), on(3_000, 99)]);
        assert!((frame_of(out[1_000]) - 21_000.0).abs() < 0.1);
        assert!((frame_of(out[5_000]) - 12_000.0).abs() < 0.5);
    }

    #[test]
    fn reversed_material_starts_from_its_end() {
        let mut s = sampler(ramp(10_000, &[]), &[("reverse", 1.0)]);
        let out = play(&mut s, 1_000, &[on(0, 60)]);
        assert!((frame_of(out[0]) - 9_999.0).abs() < 0.1);
        assert!((frame_of(out[500]) - 9_499.0).abs() < 0.1);
    }

    #[test]
    fn the_filter_removes_what_is_above_it() {
        let tone = |hertz: f64| Sample {
            samples: (0..48_000)
                .map(|i| (i as f64 / SR * hertz * std::f64::consts::TAU).sin() as f32)
                .collect(),
            ..ramp(0, &[])
        };
        let level = |hertz: f64| {
            // 20 Hz × 1000^0.5 = 632 Hz
            let mut s = sampler(tone(hertz), &[("cutoff", 0.5)]);
            let out = play(&mut s, 24_000, &[on(0, 60)]);
            out[12_000..].iter().fold(0.0f32, |a, b| a.max(b.abs()))
        };
        assert!(level(100.0) > 0.95);
        assert!(level(6_320.0) < 0.02);
    }

    #[test]
    fn voices_are_limited_to_the_number_set() {
        let mut s = sampler(ramp(48_000, &[]), &[("voices", 2.0)]);
        play(&mut s, 2_000, &[on(0, 60), on(0, 62), on(0, 64), on(0, 65)]);
        assert_eq!(s.voices.iter().filter(|v| v.stage != Stage::Idle).count(), 2);
    }
}
