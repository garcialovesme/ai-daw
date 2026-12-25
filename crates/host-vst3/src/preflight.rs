//! A trial run of a VST3 plug-in in another process before the application loads it.
//!
//! Loading is where plug-ins crash most, and a crash inside the application closes it. So the
//! first time a plug-in is wanted, the helper process creates one, reads its parameters and
//! destroys it. A plug-in that crashes there is not loaded; one that says it cannot start is not
//! asked again here. The result is kept, per version of the file, so it costs time only once.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use vst3_host::process_isolation::{HostCommand, HostResponse, PluginHostProcess};

use crate::error::HostError;

/// How long a failure is remembered. One attempt to use a plug-in asks for it a few times, but
/// the user may also repair it and try again.
const FAILURE_KEPT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Results {
    file: Option<PathBuf>,
    passed: HashSet<String>,
    failed: HashMap<String, (Instant, HostError)>,
}

fn results() -> &'static Mutex<Results> {
    static RESULTS: OnceLock<Mutex<Results>> = OnceLock::new();
    RESULTS.get_or_init(Mutex::default)
}

/// Keeps the plug-ins that have passed in `file` between runs of the application.
pub fn init(file: PathBuf) {
    let passed = std::fs::read(&file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    *results().lock().unwrap() = Results { file: Some(file), passed, failed: HashMap::new() };
}

/// Forgets that `path` has passed, after it has crashed in the application.
pub fn forget(path: &Path) {
    let mut results = results().lock().unwrap();
    if results.passed.remove(&key(path)) {
        save(&results);
    }
}

/// Makes sure that the plug-in at `path` can be loaded.
pub fn check(path: &Path) -> Result<(), HostError> {
    let key = key(path);
    {
        let results = results().lock().unwrap();
        if results.passed.contains(&key) {
            return Ok(());
        }
        if let Some((at, error)) = results.failed.get(&key) {
            if at.elapsed() < FAILURE_KEPT {
                return Err(error.clone());
            }
        }
    }
    let started = Instant::now();
    let outcome = try_out(path);
    let took = started.elapsed().as_millis();
    let mut results = results().lock().unwrap();
    match outcome {
        Outcome::Passed => {
            crate::diag::info(format!("trial run of {} passed in {took} ms", path.display()));
            results.failed.remove(&key);
            results.passed.insert(key);
            save(&results);
            Ok(())
        }
        Outcome::Failed(error) => {
            crate::diag::info(format!("trial run of {}: {error}", path.display()));
            results.failed.insert(key, (Instant::now(), error.clone()));
            Err(error)
        }
        // Says nothing about the plug-in, so it is loaded as if there were no trial runs.
        Outcome::Unknown(why) => {
            crate::diag::info(format!("no trial run of {}: {why}", path.display()));
            Ok(())
        }
    }
}

/// The error for a plug-in that did not load, told from what the host library says about it.
pub(crate) fn load_error(message: String) -> HostError {
    if message.contains("initialize failed") {
        HostError::Refused(message)
    } else {
        HostError::Load(message)
    }
}

enum Outcome {
    Passed,
    Failed(HostError),
    Unknown(String),
}

fn try_out(path: &Path) -> Outcome {
    let mut helper = match PluginHostProcess::new(None, crate::plugin_thread::LOAD_TIMEOUT) {
        Ok(helper) => helper,
        Err(why) => return Outcome::Unknown(why),
    };
    let load = HostCommand::LoadPlugin {
        path: path.display().to_string(),
        sample_rate: 44_100.0,
        block_size: 512,
        tempo: 120.0,
        time_sig_numerator: 4,
        time_sig_denominator: 4,
        class_id: None,
    };
    for command in [load, HostCommand::GetAllParameters, HostCommand::UnloadPlugin] {
        let loading = matches!(command, HostCommand::LoadPlugin { .. });
        match helper.send_command(command) {
            Ok(HostResponse::Error { message }) if loading => {
                return Outcome::Failed(load_error(message));
            }
            Ok(_) => {}
            // A window asking for a licence, for example, can hold it up; that is the user's to
            // answer, in the application.
            Err(why) if why.to_lowercase().contains("timed out") => return Outcome::Unknown(why),
            Err(why) => return Outcome::Failed(HostError::Crashed(why)),
        }
    }
    Outcome::Passed
}

/// Names a version of a plug-in: its path, and the size and time of its files.
fn key(path: &Path) -> String {
    fn add(path: &Path, depth: usize, size: &mut u64, time: &mut u64) {
        let Ok(meta) = std::fs::metadata(path) else { return };
        if meta.is_dir() {
            // The library is at Contents/<system>/; what is deeper does not matter here.
            if depth < 3 {
                for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
                    add(&entry.path(), depth + 1, size, time);
                }
            }
            return;
        }
        *size += meta.len();
        let modified = meta.modified().ok().and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok());
        *time = (*time).max(modified.map_or(0, |t| t.as_secs()));
    }
    let (mut size, mut time) = (0, 0);
    add(path, 0, &mut size, &mut time);
    format!("{}|{size}|{time}", path.display())
}

fn save(results: &Results) {
    let Some(file) = &results.file else { return };
    let Ok(bytes) = serde_json::to_vec(&results.passed) else { return };
    let temp = file.with_extension("json.tmp");
    if std::fs::write(&temp, bytes).is_ok() {
        let _ = std::fs::rename(&temp, file);
    }
}
