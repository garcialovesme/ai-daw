//! What the application remembers about plug-ins that crash, and tells the user.
//!
//! The protection itself is in `ai_daw_host_vst3`: `preflight` tries a plug-in out in another
//! process, `crash_guard` contains or records a crash in this one.

use std::path::Path;
use std::sync::Arc;

use ai_daw_host_vst3::{crash_guard, preflight, HostError};

use crate::state::AppState;
#[allow(unused_imports)] // the headless build has methods instead
use crate::tauri_api::{Emitter, Manager};

/// Sent to the interface when a plug-in crashes while in use.
pub const EVENT_PLUGIN_CRASHED: &str = "engine://plugin-crashed";

/// Puts the protection in place, and sets aside the plug-in that ended the last run, if one did.
/// The list of plug-ins set aside must have been read already.
pub fn init(dir: &Path) {
    preflight::init(dir.join("plugin-checks.json"));
    let note = dir.join("plugin-crash.note");
    if let Some(plugin) = crash_guard::take_note(&note) {
        let name = plugin.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        crate::logging::info(format!("[plugin] the last run was ended by {}", plugin.display()));
        preflight::forget(&plugin);
        crate::quarantine::note(&plugin, &name, "插件崩溃，导致应用退出");
    }
    crash_guard::set_note_file(&note);
    crash_guard::install();
}

/// Sets a plug-in aside if `error` means that trying it again could hurt.
pub fn note_failure(path: &Path, name: &str, error: &HostError) {
    if matches!(error, HostError::Crashed(_)) {
        preflight::forget(path);
    }
    if error.is_dangerous() {
        crate::quarantine::note(path, name, &error.to_string());
    }
}

/// Deals with the crashes since the last call that no one was waiting to hear about, such as in
/// a plug-in's window. Called regularly.
pub fn report_crashes(app: &crate::tauri_api::AppHandle) {
    for (module, what) in ai_daw_host_vst3::take_crashed() {
        let state = app.state::<Arc<AppState>>();
        let entry = state
            .catalog_snapshot()
            .into_iter()
            .find(|entry| std::fs::canonicalize(&entry.path).is_ok_and(|path| path == module));
        let (path, name) = match entry {
            Some(entry) => (entry.path, entry.name),
            None => {
                let name = module.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                (module, name)
            }
        };
        crate::logging::info(format!("[plugin] {name} crashed: {what}"));
        note_failure(&path, &name, &HostError::Crashed(what));
        let _ = app.emit(EVENT_PLUGIN_CRASHED, &name);
    }
}
