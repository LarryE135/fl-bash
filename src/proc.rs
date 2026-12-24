//! Child-process bookkeeping: timeouts, Ctrl+C / termination of the whole process tree.
//!
//! * Windows: at start-up flash-sh puts itself into a Job Object with
//!   KILL_ON_JOB_CLOSE. Every process it starts (and their children) is in that job,
//!   so terminating the job kills the whole tree, and if flash-sh itself is killed the
//!   job handle closes and Windows kills the rest.
//! * Unix: every child gets its own process group (when stdin is not a terminal) and we
//!   remember it; on timeout / SIGINT / SIGTERM we SIGKILL each group.
use std::process::{Child, Command};
use std::sync::Mutex;

static CHILDREN: Mutex<Vec<u32>> = Mutex::new(Vec::new());

#[cfg(windows)]
static JOB: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// Keep console children from popping a new visible console window on Windows.
///
/// When flash-sh itself runs without a visible console (Claude Code / Codex and other
/// hosts that spawn bash detached, hooks, IDE tasks, ...), a child console process
/// started with default creation flags gets a brand-new visible console window, which
/// shows up as a black terminal flashing (or lingering for long commands). If our own
/// console is absent or hidden, start children with CREATE_NO_WINDOW instead. In an
/// interactive terminal (visible console) children keep inheriting it as before.
#[cfg(windows)]
fn hide_child_console(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    unsafe {
        let hwnd = windows_sys::Win32::System::Console::GetConsoleWindow();
        if hwnd.is_null()
            || windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(hwnd) == 0
        {
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
    }
}

#[cfg(not(windows))]
fn hide_child_console(_cmd: &mut Command) {}

/// Build a `Command` with the console-window guard already applied.
///
/// Use this instead of `std::process::Command::new` for every child process so
/// that new spawn sites cannot forget `hide_child_console`.
pub fn hidden_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(program);
    hide_child_console(&mut cmd);
    cmd
}

/// Hide flash-sh's own console window when it was spawned non-interactively.
///
/// Some hosts spawn the shell with default creation flags from a console-less
/// process, so Windows hands flash-sh a fresh visible console window. If neither
/// stdin nor stdout is a real console (both are pipes/files/NUL), nobody is
/// looking at that window: hide it right away. A console attached to an
/// interactive terminal is left untouched (even with stdout redirected).
#[cfg(windows)]
pub fn hide_own_console_if_noninteractive() {
    use windows_sys::Win32::System::Console::{
        GetConsoleMode, GetConsoleWindow, GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindowVisible, ShowWindow, SW_HIDE};
    unsafe {
        let hwnd = GetConsoleWindow();
        if hwnd.is_null() || IsWindowVisible(hwnd) == 0 {
            return;
        }
        let mut mode = 0u32;
        let stdin_console = {
            let h = GetStdHandle(STD_INPUT_HANDLE);
            !h.is_null() && GetConsoleMode(h, &mut mode) != 0
        };
        let stdout_console = {
            let h = GetStdHandle(STD_OUTPUT_HANDLE);
            !h.is_null() && GetConsoleMode(h, &mut mode) != 0
        };
        if !stdin_console && !stdout_console {
            ShowWindow(hwnd, SW_HIDE);
        }
    }
}

#[cfg(not(windows))]
pub fn hide_own_console_if_noninteractive() {}

#[cfg(unix)]
static OWN_GROUPS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(unix)]
static SIG_PIPE_W: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

#[cfg(unix)]
static SIG_PIPE_R: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

/// The helper thread that reads the self-pipe is started lazily, just before the first child
/// process (see `configure`): a script that never runs one does not pay for a thread at startup.
#[cfg(unix)]
static SIG_THREAD: std::sync::Once = std::sync::Once::new();
#[cfg(unix)]
static SIG_THREAD_UP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(unix)]
unsafe fn errno_ptr() -> Option<*mut libc::c_int> {
    #[cfg(any(target_os = "linux", target_os = "android", target_os = "redox"))]
    {
        Some(libc::__errno_location())
    }
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "dragonfly"))]
    {
        Some(libc::__error())
    }
    #[cfg(any(target_os = "openbsd", target_os = "netbsd"))]
    {
        Some(libc::__errno())
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "redox",
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "openbsd",
        target_os = "netbsd"
    )))]
    {
        None
    }
}

#[cfg(unix)]
extern "C" fn on_signal(sig: libc::c_int) {
    if !SIG_THREAD_UP.load(std::sync::atomic::Ordering::SeqCst) {
        // no child process was ever started, so there is nothing to kill: leave right here
        // (async-signal-safe), with the same status the helper thread would use
        unsafe { libc::_exit(128 + sig) }
    }
    let b = sig as u8;
    let wr = SIG_PIPE_W.load(std::sync::atomic::Ordering::Relaxed);
    if wr >= 0 {
        unsafe {
            let ep = errno_ptr();
            let saved = ep.map(|p| *p);
            let _ = libc::write(wr, &b as *const u8 as *const libc::c_void, 1);
            if let (Some(p), Some(e)) = (ep, saved) {
                *p = e;
            }
        }
    }
}

#[cfg(unix)]
fn start_sig_thread() {
    SIG_THREAD.call_once(|| {
        let rd = SIG_PIPE_R.load(std::sync::atomic::Ordering::SeqCst);
        if rd < 0 {
            return;
        }
        let spawned = std::thread::Builder::new().spawn(move || loop {
            let mut b = [0u8; 1];
            let n = unsafe { libc::read(rd, b.as_mut_ptr() as *mut libc::c_void, 1) };
            if n == 1 {
                kill_all_and_exit(128 + b[0] as i32, None);
            }
            if n == 0 {
                break;
            }
        });
        if spawned.is_ok() {
            SIG_THREAD_UP.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    });
}

/// Called once by the main shell process (not by applets).
pub fn init() {
    #[cfg(unix)]
    unsafe {
        OWN_GROUPS.store(libc::isatty(0) == 0, std::sync::atomic::Ordering::SeqCst);
        // Self-pipe: the handler only writes the signal number into a pipe; a helper thread
        // reads it and does the real work (killing children is not async-signal-safe).
        // Earlier versions *blocked* the signals and used sigwait, but a blocked mask is
        // inherited by every child process, so `kill -TERM` / Ctrl+C never reached them.
        let mut fds = [0 as libc::c_int; 2];
        if libc::pipe(fds.as_mut_ptr()) == 0 {
            for fd in fds {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            let fl = libc::fcntl(fds[1], libc::F_GETFL);
            if fl >= 0 {
                libc::fcntl(fds[1], libc::F_SETFL, fl | libc::O_NONBLOCK);
            }
            SIG_PIPE_W.store(fds[1], std::sync::atomic::Ordering::SeqCst);
            SIG_PIPE_R.store(fds[0], std::sync::atomic::Ordering::SeqCst);
            for s in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
                let mut sa: libc::sigaction = std::mem::zeroed();
                sa.sa_sigaction = on_signal as *const () as usize;
                sa.sa_flags = libc::SA_RESTART;
                libc::sigemptyset(&mut sa.sa_mask);
                libc::sigaction(s, &sa, std::ptr::null_mut());
            }
            // the reader thread starts with the first child process (start_sig_thread)
        }
    }
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
        // The Job Object is created lazily, just before the first child process (ensure_job):
        // a script that never starts one does not pay for three kernel calls at startup.
        unsafe extern "system" fn handler(ctrl: u32) -> i32 {
            // CTRL_C_EVENT=0, CTRL_BREAK_EVENT=1, CLOSE=2
            let code = if ctrl == 0 || ctrl == 1 { 130 } else { 143 };
            kill_all_and_exit(code, None)
        }
        // A parent that started us with CREATE_NEW_PROCESS_GROUP (or that ignores Ctrl+C) leaves
        // Ctrl+C disabled for us; turn it back on so the handler below sees it.
        SetConsoleCtrlHandler(None, 0);
        SetConsoleCtrlHandler(Some(handler), 1);
    }
}

/// Windows: put flash-sh into a Job Object with KILL_ON_JOB_CLOSE, once, before the first child
/// process is created (children inherit the job, so terminating it kills the whole tree, and if
/// flash-sh itself dies the job handle closes and Windows kills the rest). No-op elsewhere.
pub fn ensure_job() {
    #[cfg(windows)]
    {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| unsafe {
            use windows_sys::Win32::System::JobObjects::*;
            use windows_sys::Win32::System::Threading::GetCurrentProcess;
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if !job.is_null() {
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const core::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if AssignProcessToJobObject(job, GetCurrentProcess()) != 0 {
                    JOB.store(job as isize, std::sync::atomic::Ordering::SeqCst);
                } else {
                    windows_sys::Win32::Foundation::CloseHandle(job);
                }
            }
        });
    }
}

/// Prepare a command so we can kill its whole tree later.
pub fn configure(_cmd: &mut Command) {
    ensure_job();
    #[cfg(unix)]
    start_sig_thread();
    #[cfg(unix)]
    {
        if OWN_GROUPS.load(std::sync::atomic::Ordering::SeqCst) {
            use std::os::unix::process::CommandExt;
            _cmd.process_group(0);
        }
    }
}

pub fn register(c: &Child) {
    CHILDREN.lock().unwrap().push(c.id());
}

pub fn unregister(pid: u32) {
    {
        let mut v = CHILDREN.lock().unwrap();
        if let Some(i) = v.iter().position(|&p| p == pid) {
            v.swap_remove(i);
        }
    }
    crate::jobs::unnote_child(pid);
}

pub fn kill_all_and_exit(code: i32, msg: Option<&str>) -> ! {
    use std::io::Write;
    crate::shell::flush_out();
    let _ = std::io::stdout().flush();
    if let Some(m) = msg {
        eprintln!("{}", m);
    }
    let _ = std::io::stderr().flush();
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        let job = JOB.load(std::sync::atomic::Ordering::SeqCst);
        if job != 0 {
            TerminateJobObject(job as _, code as u32);
        }
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
        for pid in CHILDREN.lock().map(|v| v.clone()).unwrap_or_default() {
            if pid == 0 {
                continue;
            }
            let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !h.is_null() {
                TerminateProcess(h, code as u32);
                CloseHandle(h);
            }
        }
    }
    #[cfg(unix)]
    unsafe {
        let own = OWN_GROUPS.load(std::sync::atomic::Ordering::SeqCst);
        for pid in CHILDREN.lock().map(|v| v.clone()).unwrap_or_default() {
            if pid == 0 || pid > i32::MAX as u32 {
                continue;
            }
            if own && pid > 1 {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
            libc::kill(pid as i32, libc::SIGKILL);
        }
    }
    let _ = std::io::stdout().flush();
    std::process::exit(code)
}

/// Convert a non-negative finite timeout in seconds into a `Duration`, clamped to 100 years
/// so extreme values never panic in `Duration::from_secs_f64` or overflow `Instant`.
pub fn safe_duration(secs: f64) -> Option<std::time::Duration> {
    const MAX_TIMEOUT_SECS: f64 = 3_153_600_000.0; // 100 years
    if !secs.is_finite() || secs < 0.0 {
        return None;
    }
    let clamped = secs.min(MAX_TIMEOUT_SECS);
    std::time::Duration::try_from_secs_f64(clamped).ok()
}

pub fn start_timeout(secs: f64) {
    let Some(dur) = safe_duration(secs) else {
        return;
    };
    std::thread::spawn(move || {
        std::thread::sleep(dur);
        kill_all_and_exit(124, Some(&format!("flash-sh: timed out after {}s, process tree killed", secs)));
    });
}

/// `timeout` started as an applet process (from xargs, find -exec, env ...): nothing to set up;
/// the child gets its own process group / Job Object in timeout::run.
pub fn init_applet_tree() {}

/// Applet processes: restore default SIGPIPE so `yes | head` terminates quietly.
pub fn applet_init() {
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

/// Exit status of a finished child, bash style (128+signal on Unix).
pub fn status_code(st: std::process::ExitStatus) -> i32 {
    if let Some(c) = st.code() {
        return win_signal_status(c);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(s) = st.signal() {
            return 128 + s;
        }
    }
    1
}

/// MSYS/Cygwin programs (Git Bash's sh, coreutils) killed by a signal report the exit code
/// `signal << 8` to a native parent (TERM -> 3840, INT -> 512). Git Bash shows these as 128+n;
/// so do we. Other codes are passed through.
pub fn win_signal_status(c: i32) -> i32 {
    if cfg!(windows) && c > 255 && c & 0xff == 0 && (1..=64).contains(&(c >> 8)) {
        128 + (c >> 8)
    } else {
        c
    }
}
