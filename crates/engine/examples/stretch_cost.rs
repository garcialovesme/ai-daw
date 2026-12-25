//! How much of one CPU core a stretched clip takes, per mode.
//!
//! `cargo run --release -p ai-daw-engine --example stretch_cost`

use std::sync::Arc;
use std::time::Instant;

use ai_daw_engine::audio::DecodedAudio;
use ai_daw_engine::model::WarpMode;
use ai_daw_engine::stretch::{Reading, Stretcher};
use ai_daw_engine::transients::transients;
use ai_daw_engine::warp::Curve;

const SR: f64 = 48_000.0;
const BLOCK: usize = 128;

fn main() {
    let samples = (0..SR as usize * 20 * 2)
        .map(|i| {
            let t = (i / 2) as f64 / SR;
            let beat = t % 0.5;
            ((t * 700.0).sin() * 0.2 + (t * 9_000.0).sin() * (-beat * 40.0).exp()) as f32
        })
        .collect();
    let audio = Arc::new(DecodedAudio { samples, channels: 2, sample_rate: SR });
    println!("{:>8}  {:>7}  {:>12}", "mode", "load", "worst block");
    for (name, mode) in [
        ("Beats", WarpMode::Beats),
        ("Tones", WarpMode::Tones),
        ("Texture", WarpMode::Texture),
        ("RePitch", WarpMode::RePitch),
        ("Complex", WarpMode::Complex),
    ] {
        let reading = Reading {
            curve: Curve::line((0.0, 0.0), 0.9),
            end: audio.frames() as f64,
            mode,
            pitch_semitones: 3.0,
            source_ratio: 1.0,
        };
        let mut stretcher = Stretcher::new(audio.clone(), &reading, transients(&audio));
        let (mut total, mut worst, mut blocks) = (0.0, 0.0f64, 0);
        let mut sum = 0.0;
        'clip: loop {
            let start = Instant::now();
            for _ in 0..BLOCK {
                let Some((l, r)) = stretcher.next_frame() else { break 'clip };
                sum += l + r;
            }
            let took = start.elapsed().as_secs_f64();
            total += took;
            worst = worst.max(took);
            blocks += 1;
        }
        std::hint::black_box(sum);
        let budget = BLOCK as f64 / SR;
        println!("{name:>8}  {:>6.2}%  {:>9.0} µs", total / blocks as f64 / budget * 100.0, worst * 1e6);
    }
}
