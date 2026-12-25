//! Keeps a crash in a plug-in from closing the application, where that is possible.
//!
//! Plug-ins run inside the application's process, so by default a memory error in one ends
//! everything. Two things are done about it on Windows:
//!
//! - **On a plug-in's own thread** (see `plugin_thread`), where it is created, shows its window,
//!   handles its timers and is destroyed, the crashed thread is parked for good. The module is
//!   marked as crashed and never entered again; the rest of the application goes on.
//! - **On any other thread** (sound is processed on the audio thread) nothing can be saved, but
//!   the module at fault is written to a note, so that the next start can leave it out.
//!
//! What crashed may have damaged memory of others, so the user should still save and restart.
//! Other systems have no guard; there, the trial run of `preflight` is the protection.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Whether, and where, a module has crashed on its thread.
#[derive(Default)]
pub struct Crash {
    happened: AtomicBool,
    reported: AtomicBool,
    code: AtomicUsize,
    address: AtomicUsize,
}

impl Crash {
    pub fn happened(&self) -> bool {
        self.happened.load(Ordering::Acquire)
    }

    /// Describes the crash, if there was one.
    pub fn what(&self) -> Option<String> {
        self.happened().then(|| {
            let address = self.address.load(Ordering::Relaxed);
            format!("{:#x}, {}", self.code.load(Ordering::Relaxed), imp::describe(address))
        })
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub(crate) fn take_unreported(&self) -> Option<String> {
        let what = self.what()?;
        (!self.reported.swap(true, Ordering::AcqRel)).then_some(what)
    }
}

pub use imp::{disarm, install, set_note_file, watch_this_thread};

/// Reads and removes the note a crashed run has left: the plug-in at fault.
pub fn take_note(file: &Path) -> Option<PathBuf> {
    let bytes = std::fs::read(file).ok()?;
    let _ = std::fs::remove_file(file);
    let units: Vec<u16> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    plugin_of(Path::new(&String::from_utf16_lossy(&units)))
}

/// The plug-in that `module`, a loaded library, belongs to: itself, or the bundle around it.
fn plugin_of(module: &Path) -> Option<PathBuf> {
    module
        .ancestors()
        .filter(|path| {
            path.extension().is_some_and(|ext| {
                ext.eq_ignore_ascii_case("vst3") || ext.eq_ignore_ascii_case("clap")
            })
        })
        .last()
        .map(Path::to_path_buf)
}

#[cfg(target_os = "windows")]
mod imp {
    use super::*;

    use std::cell::Cell;
    use std::ptr;
    use std::sync::{Arc, OnceLock};

    use winapi::um::errhandlingapi::SetUnhandledExceptionFilter;
    use winapi::um::fileapi::{CreateFileW, WriteFile, CREATE_ALWAYS};
    use winapi::um::handleapi::{CloseHandle, INVALID_HANDLE_VALUE};
    use winapi::um::libloaderapi::{
        GetModuleFileNameW, GetModuleHandleExW, GetModuleHandleW,
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    };
    use winapi::um::synchapi::Sleep;
    use winapi::um::winbase::INFINITE;
    use winapi::um::winnt::{EXCEPTION_POINTERS, FILE_ATTRIBUTE_NORMAL, GENERIC_WRITE};

    const EXCEPTION_CONTINUE_SEARCH: i32 = 0;

    static NOTE_FILE: OnceLock<Vec<u16>> = OnceLock::new();
    static DISARMED: AtomicBool = AtomicBool::new(false);

    thread_local! {
        /// The state of the module this thread belongs to. Never freed.
        static WATCHED: Cell<*const Crash> = const { Cell::new(ptr::null()) };
    }

    /// Where to note the plug-in at fault when the application goes down.
    pub fn set_note_file(file: &Path) {
        use std::os::windows::ffi::OsStrExt;
        let _ = NOTE_FILE.set(file.as_os_str().encode_wide().chain(Some(0)).collect());
    }

    /// Puts the guard in place, in front of any that a plug-in has put there.
    pub fn install() {
        // SAFETY: `filter` has the required signature and lives as long as the process.
        unsafe {
            SetUnhandledExceptionFilter(Some(filter));
        }
    }

    /// Stops guarding. At exit, crashes in the last clean-up of plug-ins should not matter.
    pub fn disarm() {
        DISARMED.store(true, Ordering::Release);
    }

    /// From now on, a crash on this thread sets `crash` and parks the thread.
    pub fn watch_this_thread(crash: Arc<Crash>) {
        WATCHED.with(|watched| watched.set(Arc::into_raw(crash)));
    }

    /// Runs on the crashed thread. Memory may be damaged, so it must not allocate.
    unsafe extern "system" fn filter(info: *mut EXCEPTION_POINTERS) -> i32 {
        if DISARMED.load(Ordering::Acquire) || info.is_null() || (*info).ExceptionRecord.is_null() {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        let record = &*(*info).ExceptionRecord;
        let address = record.ExceptionAddress as usize;
        let module = module_at(address);

        let watched = WATCHED.try_with(Cell::get).unwrap_or(ptr::null());
        // A thread that crashed inside ntdll may hold the lock of the heap. Parked, it would
        // freeze every other thread, which is worse than closing.
        if !watched.is_null() && module != GetModuleHandleW(NTDLL.as_ptr()) as usize {
            let crash = &*watched;
            crash.code.store(record.ExceptionCode as usize, Ordering::Relaxed);
            crash.address.store(address, Ordering::Relaxed);
            crash.happened.store(true, Ordering::Release);
            loop {
                Sleep(INFINITE);
            }
        }
        write_note(module);
        EXCEPTION_CONTINUE_SEARCH
    }

    const NTDLL: [u16; 10] = {
        let name = b"ntdll.dll\0";
        let mut wide = [0; 10];
        let mut i = 0;
        while i < name.len() {
            wide[i] = name[i] as u16;
            i += 1;
        }
        wide
    };

    /// The base of the library that `address` is in, or 0.
    fn module_at(address: usize) -> usize {
        let mut module = ptr::null_mut();
        // SAFETY: with these flags the address is only looked up, never read.
        unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                    | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                address as *const u16,
                &mut module,
            );
        }
        module as usize
    }

    /// Writes the path of `module` to the note if it is a plug-in.
    unsafe fn write_note(module: usize) {
        let Some(file) = NOTE_FILE.get() else { return };
        if module == 0 {
            return;
        }
        let mut name = [0u16; 1024];
        let len = GetModuleFileNameW(module as _, name.as_mut_ptr(), name.len() as u32) as usize;
        if len < 5 || len >= name.len() {
            return;
        }
        let is = |ext: &[u8; 5]| {
            name[len - 5..len].iter().zip(ext).all(|(c, e)| (*c | 0x20) == u16::from(e | 0x20))
        };
        if !is(b".vst3") && !is(b".clap") {
            return;
        }
        let handle = CreateFileW(
            file.as_ptr(),
            GENERIC_WRITE,
            0,
            ptr::null_mut(),
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            return;
        }
        let mut written = 0;
        WriteFile(handle, name.as_ptr().cast(), len as u32 * 2, &mut written, ptr::null_mut());
        CloseHandle(handle);
    }

    /// `address` as an offset in a library, which stays the same between runs.
    pub fn describe(address: usize) -> String {
        let module = module_at(address);
        let mut name = [0u16; 1024];
        // SAFETY: the buffer is as long as stated.
        let len = unsafe {
            GetModuleFileNameW(module as _, name.as_mut_ptr(), name.len() as u32) as usize
        };
        if module == 0 || len == 0 {
            return format!("{address:#x}");
        }
        let path = PathBuf::from(String::from_utf16_lossy(&name[..len]));
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        format!("{file}+{:#x}", address - module)
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use super::*;

    pub fn set_note_file(_file: &Path) {}
    pub fn install() {}
    pub fn disarm() {}
    pub fn watch_this_thread(_crash: std::sync::Arc<Crash>) {}
    pub fn describe(address: usize) -> String {
        format!("{address:#x}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_names_the_plugin_and_is_read_once() {
        let file = std::env::temp_dir().join(format!("aidaw-crash-note-{}", std::process::id()));
        let module = "/p/Big Synth.vst3/Contents/x86_64-win/Big Synth.vst3";
        let bytes: Vec<u8> = module.encode_utf16().flat_map(u16::to_le_bytes).collect();
        std::fs::write(&file, bytes).unwrap();
        assert_eq!(take_note(&file), Some(PathBuf::from("/p/Big Synth.vst3")));
        assert_eq!(take_note(&file), None);
        assert_eq!(plugin_of(Path::new("/p/Small.vst3")), Some(PathBuf::from("/p/Small.vst3")));
        assert_eq!(plugin_of(Path::new("/windows/kernel32.dll")), None);
    }
}
