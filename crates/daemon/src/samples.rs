//! Listing sample folders for the browser on the left of the interface.

use std::path::Path;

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
}
