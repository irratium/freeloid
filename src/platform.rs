//! Platform adapters.
//!
//! Windows 10/11 cold-start and stability optimizations live in
//! `platform::windows` and are compiled out on other platforms. The rest of the
//! app only calls the thin wrappers below.

#[cfg(target_os = "windows")]
mod windows {
    use std::io::Write;
    use std::sync::OnceLock;
    use std::time::Instant;

    const SEM_FAILCRITICALERRORS: u32 = 0x0001;
    const SEM_NOGPFAULTERRORBOX: u32 = 0x0002;
    const SEM_NOOPENFILEERRORBOX: u32 = 0x8000;
    const THREAD_PRIORITY_ABOVE_NORMAL: i32 = 1;
    const THREAD_PRIORITY_BELOW_NORMAL: i32 = -1;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetErrorMode(mode: u32) -> u32;
        fn GetCurrentThread() -> *mut core::ffi::c_void;
        fn SetThreadPriority(thread: *mut core::ffi::c_void, priority: i32) -> i32;
    }

    pub(crate) fn configure_startup() {
        // Suppress system modal error boxes for missing optional DLLs/files.
        // The app reports its own startup error instead of hanging on a dialog.
        unsafe {
            SetErrorMode(
                SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX,
            );
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
        }
    }

    /// Windows background worker: lower priority and panic isolation so a
    /// failed render/import task cannot take down the whole application.
    pub(crate) fn spawn_worker<F>(_name: &'static str, work: F) -> std::thread::JoinHandle<()>
    where
        F: FnOnce() + Send + 'static,
    {
        std::thread::spawn(move || {
            unsafe {
                SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
            }
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
            if result.is_err() {
                eprintln!("Freeloid: background worker panicked");
            }
        })
    }

    pub(crate) fn delay_automatic_update_check(manual: bool) {
        if !manual {
            // Do not compete with the first frame and TLS/network setup on a
            // cold Windows start.
            std::thread::sleep(std::time::Duration::from_millis(1800));
        }
    }

    /// Optional startup timing trace. Writes only when
    /// `FREELOID_START_TRACE_FILE` is set.
    pub(crate) fn trace_startup(stage: &str) {
        static START: OnceLock<Instant> = OnceLock::new();
        let start = START.get_or_init(Instant::now);
        let Some(path) = std::env::var_os("FREELOID_START_TRACE_FILE") else {
            return;
        };
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(
                file,
                "{stage}\t{:.3}",
                start.elapsed().as_secs_f64() * 1000.
            );
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod other {
    pub(crate) fn configure_startup() {}

    pub(crate) fn spawn_worker<F>(_name: &'static str, work: F) -> std::thread::JoinHandle<()>
    where
        F: FnOnce() + Send + 'static,
    {
        std::thread::spawn(work)
    }

    pub(crate) fn delay_automatic_update_check(_manual: bool) {}

    pub(crate) fn trace_startup(_stage: &str) {}
}

#[cfg(not(target_os = "windows"))]
pub(crate) use other::*;
#[cfg(target_os = "windows")]
pub(crate) use windows::*;
