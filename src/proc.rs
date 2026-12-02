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

#[cfg(unix)]
static mut OWN_GROUPS: bool = false;

#[cfg(unix)]
static mut SIG_PIPE_W: libc::c_int = -1;

#[cfg(unix)]
static mut SIG_PIPE_R: libc::c_int = -1;

/// The helper thread that reads the self-pipe is started lazily, just before the first child
/// process (see `configure`): a script that never runs one does not pay for a thread at startup.
#[cfg(unix)]
static SIG_THREAD: std::sync::Once = std::sync::Once::new();
#[cfg(unix)]
static SIG_THREAD_UP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn on_signal(sig: libc::c_int) {
    if !SIG_THREAD_UP.load(std::sync::atomic::Ordering::SeqCst) {
        // no child process was ever started, so there is nothing to kill: leave right here
        // (async-signal-safe), with the same status the helper thread would use
        unsafe { libc::_exit(128 + sig) }
    }
    let b = sig as u8;
    unsafe {
        libc::write(SIG_PIPE_W, &b as *const u8 as *const libc::c_void, 1);
    }
}

#[cfg(unix)]
fn start_sig_thread() {
    SIG_THREAD.call_once(|| unsafe {
        let rd = SIG_PIPE_R;
        if rd < 0 {
            return;
        }
        let spawned = std::thread::Builder::new().stack_size(64 * 1024).spawn(move || loop {
            let mut b = [0u8; 1];
            let n = libc::read(rd, b.as_mut_ptr() as *mut libc::c_void, 1);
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
        OWN_GROUPS = libc::isatty(0) == 0;
        // Self-pipe: the handler only writes the signal number into a pipe; a helper thread
        // reads it and does the real work (killing children is not async-signal-safe).
        // Earlier versions *blocked* the signals and used sigwait, but a blocked mask is
        // inherited by every child process, so `kill -TERM` / Ctrl+C never reached them.
        let mut fds = [0 as libc::c_int; 2];
        if libc::pipe(fds.as_mut_ptr()) == 0 {
            for fd in fds {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            SIG_PIPE_W = fds[1];
            for s in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
                let mut sa: libc::sigaction = std::mem::zeroed();
                sa.sa_sigaction = on_signal as usize;
                sa.sa_flags = libc::SA_RESTART;
                libc::sigemptyset(&mut sa.sa_mask);
                libc::sigaction(s, &sa, std::ptr::null_mut());
            }
            SIG_PIPE_R = fds[0];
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
    unsafe {
        if OWN_GROUPS {
            use std::os::unix::process::CommandExt;
            _cmd.process_group(0);
        }
    }
}

pub fn register(c: &Child) {
    CHILDREN.lock().unwrap().push(c.id());
}

pub fn unregister(pid: u32) {
    let mut v = CHILDREN.lock().unwrap();
    if let Some(i) = v.iter().position(|&p| p == pid) {
        v.swap_remove(i);
    }
}

pub fn kill_all_and_exit(code: i32, msg: Option<&str>) -> ! {
    if let Some(m) = msg {
        eprintln!("{}", m);
    }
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
            let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !h.is_null() {
                TerminateProcess(h, code as u32);
                CloseHandle(h);
            }
        }
    }
    #[cfg(unix)]
    unsafe {
        for pid in CHILDREN.lock().map(|v| v.clone()).unwrap_or_default() {
            if OWN_GROUPS {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
            libc::kill(pid as i32, libc::SIGKILL);
        }
    }
    use std::io::Write;
    let _ = std::io::stdout().flush();
    std::process::exit(code)
}

pub fn start_timeout(secs: f64) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs_f64(secs));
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
