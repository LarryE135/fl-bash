//! The file creation mask of the shell running on the current thread.
//!
//! flash-sh runs subshells (`( … )`, `$( … )`, pipeline stages, `&` jobs) on threads of one
//! process, so a subshell's `umask` can't change the process mask: that would leak into the
//! parent and every other thread. The main shell keeps the process mask in step with its own
//! (`PROC_UMASK`); a subshell whose mask differs records it here, per thread, and everything
//! that creates a file, a directory or a process applies it explicitly.

use std::cell::Cell;
use std::sync::atomic::{AtomicU32, Ordering};

/// The process mask, as the main shell last set it (u32::MAX: not read yet).
static PROC_UMASK: AtomicU32 = AtomicU32::new(u32::MAX);

thread_local! {
    /// The mask of the subshell running on this thread, when it runs one.
    static THREAD_UMASK: Cell<Option<u32>> = const { Cell::new(None) };
}

/// The process mask (read once from the OS, then kept by `set_process_umask`).
pub fn process_umask() -> u32 {
    let m = PROC_UMASK.load(Ordering::Relaxed);
    if m != u32::MAX {
        return m;
    }
    #[cfg(unix)]
    let m = unsafe {
        let m = libc::umask(0o022);
        libc::umask(m);
        m as u32
    };
    #[cfg(not(unix))]
    let m = 0o022;
    PROC_UMASK.store(m, Ordering::Relaxed);
    m
}

/// The main shell's `umask N`: change the process mask.
pub fn set_process_umask(m: u32) {
    #[cfg(unix)]
    unsafe {
        libc::umask(m as _);
    }
    PROC_UMASK.store(m, Ordering::Relaxed);
}

/// The mask in force for the shell running on this thread.
#[cfg_attr(not(unix), allow(dead_code))]
pub fn effective() -> u32 {
    THREAD_UMASK.with(|t| t.get()).unwrap_or_else(process_umask)
}

/// The mask on this thread when it differs from the process mask (what the OS applies by itself).
pub fn override_mask() -> Option<u32> {
    let t = THREAD_UMASK.with(|t| t.get())?;
    if t == process_umask() {
        None
    } else {
        Some(t)
    }
}

/// A subshell's `umask N`.
pub fn set_thread(m: u32) {
    THREAD_UMASK.with(|t| t.set(Some(m)));
}

/// Restores the thread's previous mask when a subshell ends.
pub struct Scope(Option<u32>);

impl Drop for Scope {
    fn drop(&mut self) {
        let prev = self.0;
        THREAD_UMASK.with(|t| t.set(prev));
    }
}

/// Run a subshell with mask `m` on this thread until the returned guard drops.
pub fn scope(m: u32) -> Scope {
    let prev = THREAD_UMASK.with(|t| t.replace(Some(m)));
    Scope(prev)
}

/// A file this thread just created (it did not exist before): give it `0o666 & !mask` when the
/// thread's mask differs from the one the OS applied.
pub fn fix_new_file(f: &std::fs::File) {
    #[cfg(unix)]
    if let Some(m) = override_mask() {
        use std::os::unix::fs::PermissionsExt;
        let _ = f.set_permissions(std::fs::Permissions::from_mode(0o666 & !m));
    }
    #[cfg(not(unix))]
    let _ = f;
}

/// Same for a file created by path.
pub fn fix_new_path(p: &std::path::Path, dir: bool) {
    #[cfg(unix)]
    if let Some(m) = override_mask() {
        use std::os::unix::fs::PermissionsExt;
        let base = if dir { 0o777 } else { 0o666 };
        let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(base & !m));
    }
    #[cfg(not(unix))]
    let _ = (p, dir);
}

/// A child process started from this thread runs with the thread's mask.
pub fn apply_to_command(c: &mut std::process::Command) {
    #[cfg(unix)]
    if let Some(m) = override_mask() {
        use std::os::unix::process::CommandExt;
        // SAFETY: umask(2) is async-signal-safe and touches no memory.
        unsafe {
            c.pre_exec(move || {
                libc::umask(m as _);
                Ok(())
            });
        }
    }
    #[cfg(not(unix))]
    let _ = c;
}

/// Open `p` for writing, creating it if needed, with the thread's mask on a new file.
pub fn open_create(p: &std::path::Path, oo: &std::fs::OpenOptions) -> std::io::Result<std::fs::File> {
    let existed = override_mask().is_some() && std::fs::symlink_metadata(p).is_ok();
    let f = crate::path::open_stream(p, oo)?;
    if !existed {
        fix_new_file(&f);
    }
    Ok(f)
}
