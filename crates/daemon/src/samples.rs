//! Sample files: listing folders of them for the browser, and working out how to play them.

use std::path::Path;

use ai_daw_engine::audio::DecodedAudio;
use ai_daw_engine::model::{AudioSource, WarpMode};
use ai_daw_engine::transients::{estimate_tempo, transients};
use serde::Serialize;

/// What the audio decoder opens.
const AUDIO_EXTENSIONS: [&str; 6] = ["wav", "flac", "mp3", "ogg", "m4a", "aac"];
/// More entries than this are left out: nobody scrolls through them, and the list stays quick.
const MAX_ENTRIES: usize = 5_000;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SampleEntry {
    pub name: String,
    pub path: String,
}

/// One folder: its subfolders and the audio files in it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SampleFolder {
    pub path: String,
    pub folders: Vec<SampleEntry>,
    pub files: Vec<SampleEntry>,
    /// The folder holds more than was listed.
    pub truncated: bool,
}

/// Lists one level of `dir`. Hidden entries and other kinds of files are left out.
pub fn list(dir: &Path) -> Result<SampleFolder, String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut folders = Vec::new();
    let mut files = Vec::new();
    let mut truncated = false;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        // `metadata` follows links, so a linked sample folder opens like any other.
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        let list = if meta.is_dir() {
            &mut folders
        } else if meta.is_file() && is_audio(&path) {
            &mut files
        } else {
            continue;
        };
        if list.len() == MAX_ENTRIES {
            truncated = true;
            continue;
        }
        list.push(SampleEntry {
            name,
            path: path.to_string_lossy().into_owned(),
        });
    }
    folders.sort_by_cached_key(|entry| entry.name.to_lowercase());
    files.sort_by_cached_key(|entry| entry.name.to_lowercase());
    Ok(SampleFolder {
        path: dir.to_string_lossy().into_owned(),
        folders,
        files,
        truncated,
    })
}

fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            AUDIO_EXTENSIONS
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

/// Longest audio treated as a loop, in seconds.
const LOOP_SECONDS: f64 = 32.0;

/// What the sample editor shows of a file.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SampleAnalysis {
    pub frames: u64,
    pub sample_rate: f64,
    /// Frames at which something is struck.
    pub transients: Vec<u64>,
    pub bpm: Option<f64>,
    /// Length in beats, if the file is a loop cut to whole beats.
    pub beats: Option<f64>,
}

/// `tempo` is that of the project: of tempos that fit equally well, the nearest is reported.
pub fn analyze(path: &str, audio: &DecodedAudio, tempo: f64) -> SampleAnalysis {
    let hits = transients(audio);
    let seconds = audio.frames() as f64 / audio.sample_rate;
    let estimate = estimate_tempo(audio);
    let beats = loop_beats(&file_name(path), seconds, hits.len(), estimate, tempo);
    SampleAnalysis {
        frames: audio.frames() as u64,
        sample_rate: audio.sample_rate,
        transients: hits.to_vec(),
        bpm: beats.map(|beats| beats * 60.0 / seconds).or(estimate),
        beats,
    }
}

/// How a file is played when it is added to the project, and its length in beats if it is a loop.
/// Loops follow the tempo and repeat; anything else plays once at its own speed.
pub fn source_for(path: &str, audio: &DecodedAudio, tempo: f64) -> (AudioSource, Option<f64>) {
    let plain = AudioSource {
        path: path.to_string(),
        frames: Some(audio.frames() as u64),
        ..Default::default()
    };
    if audio.frames() as f64 / audio.sample_rate > LOOP_SECONDS {
        return (plain, None);
    }
    let found = analyze(path, audio, tempo);
    let Some(beats) = found.beats else { return (plain, None) };
    let percussive = found.transients.len() as f64 >= beats;
    let source = AudioSource {
        warp_bpm: found.bpm,
        warp_mode: if percussive { WarpMode::Beats } else { WarpMode::Complex },
        repeat: true,
        ..plain
    };
    (source, Some(beats))
}

fn file_name(path: &str) -> String {
    let name = Path::new(path).file_stem().unwrap_or_default();
    name.to_string_lossy().to_lowercase()
}

/// How many beats a file holds if it is a loop. `name` is its name in lower case, `hits` the
/// number of hits in it, `estimate` its tempo going by the sound.
fn loop_beats(
    name: &str,
    seconds: f64,
    hits: usize,
    estimate: Option<f64>,
    tempo: f64,
) -> Option<f64> {
    if !(seconds > 0.0 && seconds <= LOOP_SECONDS && tempo > 0.0) {
        return None;
    }
    // Sample packs tend to say it.
    if let Some(bpm) = named_tempo(name) {
        let beats = seconds * bpm / 60.0;
        if beats >= 0.95 && (beats - beats.round()).abs() < 0.05 {
            return Some(beats.round());
        }
    }
    if hits < 2 && !name.contains("loop") {
        return None;
    }
    let distance = |beats: &f64| (beats * 60.0 / seconds / tempo).log2().abs();
    let nearest = |beats: Vec<f64>| {
        beats.into_iter().min_by(|a, b| distance(a).total_cmp(&distance(b)))
    };
    // Whole bars at the tempo that is heard.
    if let Some(bpm) = estimate {
        let bars = [0.5, 1.0, 2.0].map(|factor| seconds * bpm * factor / 240.0);
        let whole = |bars: &f64| *bars > 0.9 && (bars / bars.round() - 1.0).abs() < 0.01;
        let found = nearest(bars.into_iter().filter(whole).map(|b| b.round() * 4.0).collect());
        if found.is_some() {
            return found;
        }
    }
    // Otherwise the usual lengths: whole bars, or a beat or two when very short.
    nearest(vec![1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 64.0]).filter(|beats| distance(beats) <= 0.5)
}

/// The number before or after "bpm" in a file name.
fn named_tempo(name: &str) -> Option<f64> {
    let at = name.find("bpm")?;
    let separator = |c: char| matches!(c, ' ' | '_' | '-');
    let part = |c: char| c.is_ascii_digit() || c == '.';
    let before = name[..at].trim_end_matches(separator);
    let before = &before[before.trim_end_matches(part).len()..];
    let after = name[at + 3..].trim_start_matches(separator);
    let after = &after[..after.len() - after.trim_start_matches(part).len()];
    let tempo = |text: &str| text.trim_matches('.').parse().ok().filter(|t| (40.0..=250.0).contains(t));
    tempo(before).or_else(|| tempo(after))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_folders_and_audio_only_sorted_by_name() {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["Snares", "Kicks", ".cache"] {
            std::fs::create_dir(dir.path().join(folder)).unwrap();
        }
        for file in ["b.WAV", "A.flac", "notes.txt", ".hidden.wav"] {
            std::fs::write(dir.path().join(file), b"").unwrap();
        }

        let listed = list(dir.path()).unwrap();

        let names = |entries: &[SampleEntry]| -> Vec<String> {
            entries.iter().map(|entry| entry.name.clone()).collect()
        };
        assert_eq!(names(&listed.folders), ["Kicks", "Snares"]);
        assert_eq!(names(&listed.files), ["A.flac", "b.WAV"]);
        assert!(!listed.truncated);
    }

    #[test]
    fn a_missing_folder_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(list(&dir.path().join("gone")).is_err());
    }

    #[test]
    fn loops_are_recognised_by_length_name_and_sound() {
        let eight = 8.0 * 60.0 / 125.0;
        assert_eq!(loop_beats("x", eight, 8, None, 120.0), Some(8.0));
        assert_eq!(loop_beats("x", 0.5, 2, None, 120.0), Some(1.0));
        assert_eq!(loop_beats("x", 180.0, 400, Some(120.0), 120.0), None);
        assert_eq!(loop_beats("x", 0.0, 0, None, 120.0), None);
        // A single hit is a one-shot, even if it lasts a beat, unless its name says otherwise.
        assert_eq!(loop_beats("kick", 0.5, 1, None, 120.0), None);
        assert_eq!(loop_beats("pad loop", 4.0, 1, None, 120.0), Some(8.0));
        // Three bars at 90 BPM, heard as such; the length alone would suggest 16 beats.
        assert_eq!(loop_beats("x", 8.0, 12, Some(90.0), 120.0), Some(12.0));
        assert_eq!(loop_beats("break_174bpm", 16.0 * 60.0 / 174.0, 1, None, 90.0), Some(16.0));
    }

    #[test]
    fn tempos_are_read_from_names() {
        for (name, tempo) in [
            ("bass 128 bpm a", Some(128.0)),
            ("bpm_92.5_keys", Some(92.5)),
            ("909 120bpm", Some(120.0)),
            ("kick 02", None),
            ("9999bpm", None),
        ] {
            assert_eq!(named_tempo(name), tempo, "{name}");
        }
    }
}
