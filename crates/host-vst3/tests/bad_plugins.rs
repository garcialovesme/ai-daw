//! Plug-ins that crash must not take the application with them.
//!
//! Needs `cargo build -p ai-daw-bad-plugin -p ai-daw-vst3-helper` first, and is skipped without.
//! `AIDAW_REAL_VST3` may name working plug-ins (separated like PATH) to load the same way.

use std::path::{Path, PathBuf};

use ai_daw_host_vst3::{
    inspect_catalog_plugin, load_catalog_plugin, load_catalog_plugin_on_host, preflight,
    CatalogPlugin, HostError,
};
use ai_daw_plugin_api::{MidiEvent, PluginKind, ProcessContext, TimedMidiEvent};

fn built(name: &str) -> Option<PathBuf> {
    // How deep below target/debug tests are depends on the version of Cargo.
    let test = std::env::current_exe().ok()?;
    test.ancestors().skip(1).take(6).map(|dir| dir.join(name)).find(|file| file.is_file())
}

/// Puts the bad plug-in where a plug-in of the name `name` would be.
fn bad_plugin(dir: &Path, name: &str) -> Option<PathBuf> {
    let (library, inside) = if cfg!(windows) {
        ("ai_daw_bad_plugin.dll", format!("{name}.vst3"))
    } else if cfg!(target_os = "linux") {
        ("libai_daw_bad_plugin.so", format!("{name}.vst3/Contents/x86_64-linux/{name}.so"))
    } else {
        return None;
    };
    let target = dir.join(inside);
    std::fs::create_dir_all(target.parent()?).ok()?;
    std::fs::copy(built(library)?, target).ok()?;
    Some(dir.join(format!("{name}.vst3")))
}

fn entry(path: &Path) -> CatalogPlugin {
    CatalogPlugin {
        id: format!("vst3:{}", path.display()),
        name: path.file_stem().unwrap().to_string_lossy().into_owned(),
        vendor: "test".into(),
        kind: PluginKind::Instrument,
        format: "vst3".into(),
        accepts_midi: true,
        has_editor: false,
        description: None,
        path: path.to_path_buf(),
    }
}

/// One test, since the plug-in is told what to do by a variable of the whole process.
#[test]
fn a_bad_plugin_is_an_error_and_not_the_end() {
    let helper = format!("vst3-host-helper{}", std::env::consts::EXE_SUFFIX);
    let dir = std::env::temp_dir().join(format!("aidaw-bad-plugins-{}", std::process::id()));
    let (Some(helper), Some(refuses), Some(crashes)) =
        (built(&helper), bad_plugin(&dir, "Refuses"), bad_plugin(&dir, "Crashes"))
    else {
        assert!(std::env::var_os("CI").is_none(), "the helper and the bad plug-in must be built");
        eprintln!("skipped: the helper or the bad plug-in is not built");
        return;
    };
    std::env::set_var("VST3_HOST_HELPER_PATH", helper);

    // As Pigments did: without a trial run, straight into this process, twice.
    std::env::set_var("AIDAW_BAD_PLUGIN", "refuse");
    for _ in 0..2 {
        let error = load_catalog_plugin(&entry(&refuses)).err().expect("it refuses");
        assert!(matches!(error, HostError::Refused(_)), "{error:?}");
    }
    let error = load_catalog_plugin_on_host(&entry(&refuses)).err().expect("it refuses");
    assert_eq!(error.code(), "refused");
    assert!(!error.is_dangerous(), "it may be tried again at any time");

    std::env::set_var("AIDAW_BAD_PLUGIN", "crash");
    let error = load_catalog_plugin_on_host(&entry(&crashes)).err().expect("it crashes");
    assert!(matches!(error, HostError::Crashed(_)), "{error:?}");
    let error = inspect_catalog_plugin(&entry(&crashes), |_| ()).expect_err("it crashes");
    assert!(error.is_dangerous());

    // Working ones pass, make a sound, and can be closed and opened again.
    preflight::init(dir.join("checks.json"));
    let real = std::env::var_os("AIDAW_REAL_VST3").unwrap_or_default();
    for path in std::env::split_paths(&real).filter(|path| !path.as_os_str().is_empty()) {
        for round in 0..3 {
            let started = std::time::Instant::now();
            let params = inspect_catalog_plugin(&entry(&path), |plugin| plugin.params().len());
            let (mut plugin, _) = load_catalog_plugin_on_host(&entry(&path)).expect("it loads");
            plugin.prepare(48_000.0, 512);
            let mut peak = 0f32;
            for block in 0..200 {
                let (mut left, mut right) = ([0f32; 512], [0f32; 512]);
                let note = TimedMidiEvent {
                    frame: 0,
                    channel: 0,
                    event: MidiEvent::NoteOn { note: 60, velocity: 100 },
                };
                let events = if block == 20 { vec![note] } else { vec![] };
                plugin.process(
                    &ProcessContext { sample_rate: 48_000.0, block_size: 512, ..Default::default() },
                    &mut [&mut left, &mut right],
                    &events,
                );
                peak = left.iter().chain(&right).fold(peak, |peak, s| peak.max(s.abs()));
            }
            println!(
                "{} round {round}: {} parameters, peak {peak}, {} ms",
                path.display(),
                params.expect("it can be inspected"),
                started.elapsed().as_millis()
            );
            assert!(peak > 0.001, "no sound from {}", path.display());
        }
        let checks = std::fs::read_to_string(dir.join("checks.json")).unwrap_or_default();
        assert!(checks.contains(path.file_stem().unwrap().to_str().unwrap()), "{checks}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
