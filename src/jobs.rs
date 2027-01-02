//! Background jobs (r4): real PIDs, `kill` with signals / job specs, `wait -n`, `jobs`, `disown`.
//!
//! flash-sh runs subshells on threads, so a background job is one of two things:
//! * **Child** – `cmd args &` where `cmd` is an external program or an applet: it is started
//!   directly as a process and `$!` is that process's real PID (like bash).
//! * **Thread** – anything else (`{ ...; } &`, `( ... ) &`, pipelines, functions): it runs on a
//!   thread and gets a shell-side id. Every process the thread starts is recorded in its
//!   [`JobCtl`], so `kill %1` / `kill $!` reach them, and the thread stops at the next command.
use crate::ast::*;
use std::cell::RefCell;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

static NEXT_ID: AtomicU32 = AtomicU32::new(0);

/// Shell-side id for thread jobs and subshells ($BASHPID). Starts above the usual PID range.
pub fn synthetic_id() -> u32 {
    let base = 4_000_000 + (std::process::id() % 1000) * 1000;
    base + NEXT_ID.fetch_add(1, Ordering::Relaxed) % 1_000_000_000
}

#[derive(Default)]
pub struct JobCtl {
    /// 0 = running normally; otherwise the signal number the job was killed with.
    pub cancel: AtomicI32,
    pub children: Mutex<Vec<u32>>,
    owner: u32,
    ignored: AtomicU64,
    trapped: AtomicU64,
    pending: AtomicU64,
}

impl JobCtl {
    pub fn for_shell(sh: &crate::shell::Shell) -> Self {
        let ctl = Self { owner: sh.bashpid, ..Self::default() };
        ctl.sync_traps(sh);
        ctl
    }

    // Pipeline stages share child tracking, but only the job shell owns traps.
    pub fn sync_traps(&self, sh: &crate::shell::Shell) {
        if self.owner != sh.bashpid { return; }
        let (mut ignored, mut trapped) = (0, 0);
        for &(sig, name) in SIGNALS {
            if matches!(sig, 9 | 19) { continue; }
            if let Some(cmd) = sh.traps.get(name) {
                if cmd.is_empty() { ignored |= 1u64 << sig; }
                else { trapped |= 1u64 << sig; }
            }
        }
        self.ignored.store(ignored, Ordering::Release);
        self.trapped.store(trapped, Ordering::Release);
    }

    fn interrupt(&self) -> Option<i32> {
        let sig = self.cancel.load(Ordering::Acquire);
        if sig != 0 { return Some(sig); }
        let pending = self.pending.load(Ordering::Acquire);
        (pending != 0).then(|| pending.trailing_zeros() as i32)
    }
}

/// The wait builtin polls without consuming a pending trap before dispatch.
pub fn wait_signal(owner: u32) -> Option<i32> {
    CUR.with(|c| c.borrow().as_ref().filter(|j| j.owner == owner).and_then(|j| j.interrupt()))
}

pub fn take_signal(owner: u32) -> Option<i32> {
    CUR.with(|c| {
        let job = c.borrow();
        let ctl = job.as_ref().filter(|j| j.owner == owner)?;
        // Only the owner drains the queue. Senders may concurrently set other bits.
        let mask = ctl.pending.load(Ordering::Acquire);
        if mask == 0 { return None; }
        let sig = mask.trailing_zeros();
        ctl.pending.fetch_and(!(1u64 << sig), Ordering::AcqRel);
        Some(sig as i32)
    })
}

thread_local! {
    static CUR: RefCell<Option<Arc<JobCtl>>> = const { RefCell::new(None) };
}

pub fn current() -> Option<Arc<JobCtl>> {
    CUR.with(|c| c.borrow().clone())
}

pub fn set_current(c: Option<Arc<JobCtl>>) {
    CUR.with(|x| *x.borrow_mut() = c);
}

/// Signal number the current thread's job was killed with (checked between commands).
pub fn cancelled() -> Option<i32> {
    CUR.with(|c| c.borrow().as_ref().map(|j| j.cancel.load(Ordering::SeqCst)).filter(|&s| s != 0))
}

/// Called after every process start: remember it under the running job (if any).
pub fn note_child(pid: u32) {
    if let Some(j) = current() {
        let mut children = j.children.lock().unwrap();
        children.push(pid);
        if let Some(sig) = j.interrupt() {
            signal_pgid(pid, sig);
        }
    }
}

/// Called when a child process is reaped so its PID is not later signalled after OS PID reuse.
pub fn unnote_child(pid: u32) {
    if let Some(j) = current() {
        let mut v = j.children.lock().unwrap();
        if let Some(i) = v.iter().position(|&p| p == pid) {
            v.swap_remove(i);
        }
    }
}

pub enum Kind {
    // Read-only job metadata visible to `jobs` in a pipeline or $(...).
    Inherited,
    Thread(Option<std::thread::JoinHandle<i32>>),
    Child(crate::proc::Child),
}

pub struct Entry {
    /// Job number for display and %spec lookup. Process substitutions have only a PID.
    pub num: usize,
    pub pid: u32,
    pub kind: Kind,
    pub ctl: Arc<JobCtl>,
    pub cmd: String,
    pub status: Option<i32>,
    pub procsub: bool,
}

impl Entry {
    /// Non-blocking: has the job finished? Fills `status`.
    pub fn poll(&mut self) -> bool {
        if self.status.is_some() {
            return true;
        }
        let sig = self.ctl.cancel.load(Ordering::SeqCst);
        match &mut self.kind {
            Kind::Inherited => {}
            Kind::Thread(h) => {
                if h.as_ref().map_or(true, |h| h.is_finished()) {
                    let st = h.take().map(|h| h.join().unwrap_or(1)).unwrap_or(0);
                    self.status = Some(if sig != 0 { 128 + sig } else { st });
                }
            }
            Kind::Child(c) => {
                if let Ok(Some(s)) = c.try_wait() {
                    crate::proc::unregister(c.id());
                    self.status = Some(crate::proc::status_code(s));
                }
            }
        }
        self.status.is_some()
    }
    /// Blocking wait.
    pub fn finish(&mut self) -> i32 {
        if let Some(s) = self.status {
            return s;
        }
        let sig = self.ctl.cancel.load(Ordering::SeqCst);
        let st = match &mut self.kind {
            Kind::Inherited => return 127,
            Kind::Thread(h) => {
                let st = h.take().map(|h| h.join().unwrap_or(1)).unwrap_or(0);
                let sig = self.ctl.cancel.load(Ordering::SeqCst).max(sig);
                if sig != 0 {
                    128 + sig
                } else {
                    st
                }
            }
            Kind::Child(c) => {
                #[cfg(windows)]
                let r = c.wait_bg();
                #[cfg(not(windows))]
                let r = c.wait();
                let st = r.map(crate::proc::status_code).unwrap_or(1);
                crate::proc::unregister(c.id());
                st
            }
        };
        self.status = Some(st);
        st
    }
}

#[derive(Default)]
pub struct Table {
    pub list: Vec<Entry>,
    // Only PID and status survive a wait, never handles, commands or controls.
    done: Vec<(u32, i32)>,
}

// A cloned shell (substitution, pipeline or background job) has no children
// of its own yet. It must never join or consume a parent's job.
impl Clone for Table {
    fn clone(&self) -> Self { Self::default() }
}

impl Table {
    pub fn inherit(&mut self, parent: &Self) {
        self.list.extend(parent.list.iter().map(|e| Entry {
            num: e.num, pid: e.pid, kind: Kind::Inherited,
            ctl: e.ctl.clone(), cmd: e.cmd.clone(), status: e.status, procsub: e.procsub,
        }));
    }

    // A view never contains live children. Discard it before starting or
    // waiting for this shell's own jobs, so a parent handle cannot be consumed.
    pub fn own_jobs(&mut self) {
        if self.list.first().is_some_and(|e| matches!(e.kind, Kind::Inherited)) {
            self.list.clear();
        }
    }

    pub fn reap(&mut self, i: usize) -> (u32, i32) {
        let mut entry = self.list.remove(i);
        let result = (entry.pid, entry.finish());
        if matches!(entry.kind, Kind::Inherited) { return result; }
        self.remember(result.0, result.1);
        result
    }

    pub fn remember(&mut self, pid: u32, status: i32) {
        if self.done.len() == 4096 { self.done.remove(0); }
        self.done.push((pid, status));
    }

    pub fn completed(&self, spec: &str) -> Option<(u32, i32)> {
        let pid = spec.parse::<u32>().ok()?;
        self.done.iter().rev().find(|e| e.0 == pid).copied()
    }

    pub fn forget(&mut self, pid: u32) {
        self.done.retain(|e| e.0 != pid);
    }

    pub fn clear_done(&mut self) {
        self.done.clear();
    }

    pub fn add(&mut self, pid: u32, kind: Kind, ctl: Arc<JobCtl>, cmd: String) -> usize {
        self.add_inner(pid, kind, ctl, cmd, false)
    }

    pub fn add_procsub(&mut self, pid: u32, kind: Kind, ctl: Arc<JobCtl>, cmd: String) -> usize {
        self.add_inner(pid, kind, ctl, cmd, true)
    }

    fn add_inner(&mut self, pid: u32, kind: Kind, ctl: Arc<JobCtl>, cmd: String, procsub: bool) -> usize {
        self.own_jobs();
        // Process IDs can be reused after the OS child has been reaped.
        if matches!(kind, Kind::Child(_)) { self.done.retain(|e| e.0 != pid); }
        let num = if procsub { 0 } else { self.visible().next_back().map_or(1, |(_, e)| e.num + 1) };
        self.list.push(Entry { num, pid, kind, ctl, cmd, status: None, procsub });
        num
    }

    fn visible(&self) -> impl DoubleEndedIterator<Item = (usize, &Entry)> {
        self.list.iter().enumerate().filter(|(_, e)| !e.procsub)
    }

    pub fn current_previous(&self) -> (Option<usize>, Option<usize>) {
        let mut jobs = self.visible().rev().map(|(i, _)| i);
        (jobs.next(), jobs.next())
    }

    /// `jobs` and `disown` accept only visible jobs, even with a numeric PID.
    pub fn find_visible(&self, spec: &str) -> Option<usize> {
        self.find(spec).filter(|&i| !self.list[i].procsub)
    }

    /// Resolve a job spec (`%1`, `%%`, `%+`, `%-`, `%name`, `%?text`) or a pid to an index.
    pub fn find(&self, spec: &str) -> Option<usize> {
        if let Some(s) = spec.strip_prefix('%') {
            return match s {
                "" | "%" | "+" => self.current_previous().0,
                "-" => {
                    let (current, previous) = self.current_previous();
                    previous.or(current)
                }
                _ => {
                    let mut jobs = self.visible();
                    let found = if let Ok(k) = s.parse::<usize>() {
                        jobs.find(|(_, e)| e.num == k)
                    } else if let Some(t) = s.strip_prefix('?') {
                        jobs.find(|(_, e)| e.cmd.contains(t))
                    } else {
                        jobs.find(|(_, e)| e.cmd.starts_with(s))
                    };
                    found.map(|(i, _)| i)
                }
            };
        }
        // wait and kill can still target a process substitution by its exact PID.
        let pid: u32 = spec.parse().ok()?;
        self.list.iter().position(|e| e.pid == pid)
    }
}

/// Send `sig` to one OS process (never a process group broadcast).
/// Returns false if `pid`/`sig` is out of range or the process cannot be signalled.
pub fn signal_pid(pid: u32, sig: i32) -> bool {
    if pid == 0 || pid > i32::MAX as u32 || !(0..=64).contains(&sig) {
        return false;
    }
    #[cfg(unix)]
    unsafe {
        libc::kill(pid as i32, sig) == 0
    }
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
        };
        let h = OpenProcess(PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut code: u32 = 0;
        let alive = GetExitCodeProcess(h, &mut code) != 0 && code == STILL_ACTIVE as u32;
        let ok = if sig == 0 {
            alive
        } else if alive && sig != 9 && crate::proc::try_soft_signal(pid, sig) {
            true
        } else {
            alive && TerminateProcess(h, 128 + sig as u32) != 0
        };
        CloseHandle(h);
        ok
    }
}

/// Send `sig` to a shell-owned child's process group (Unix) or process (Windows).
/// Refuses `pgid <= 1` and `pgid > i32::MAX` so `kill(-1, ...)` / `kill(0, ...)` can never happen.
pub fn signal_pgid(pgid: u32, sig: i32) -> bool {
    if pgid <= 1 || pgid > i32::MAX as u32 || !(0..=64).contains(&sig) {
        return false;
    }
    #[cfg(unix)]
    unsafe {
        // children run in their own process group when flash-sh is not on a terminal
        if sig != 0 && libc::kill(-(pgid as i32), sig) == 0 {
            return true;
        }
        libc::kill(pgid as i32, sig) == 0
    }
    #[cfg(windows)]
    {
        signal_pid(pgid, sig)
    }
}

/// Signal a job: a child process directly, a thread job through its control block.
pub fn signal_entry(e: &Entry, sig: i32) -> bool {
    match &e.kind {
        Kind::Inherited => false,
        Kind::Child(c) => {
            if e.status.is_some() {
                return false;
            }
            signal_pgid(c.id(), sig)
        }
        Kind::Thread(h) => {
            if e.status.is_some() || h.as_ref().map_or(true, |h| h.is_finished()) {
                return sig == 0 && e.status.is_none() && h.is_some();
            }
            if sig == 0 {
                return true;
            }
            let bit = 1u64.checked_shl(sig as u32).unwrap_or(0);
            if e.ctl.ignored.load(Ordering::Acquire) & bit != 0 { return true; }
            // Only a default disposition cancels the job. Interrupt foreground
            // children for caught signals so the owner can run its handler.
            if e.ctl.trapped.load(Ordering::Acquire) & bit != 0 {
                e.ctl.pending.fetch_or(bit, Ordering::Release);
            } else {
                e.ctl.cancel.store(sig, Ordering::SeqCst);
            }
            for &p in e.ctl.children.lock().unwrap().iter() {
                signal_pgid(p, sig);
            }
            true
        }
    }
}

// ------------------------------------------------------------------ signals by name

pub const SIGNALS: &[(i32, &str)] = &[
    (1, "HUP"), (2, "INT"), (3, "QUIT"), (4, "ILL"), (5, "TRAP"), (6, "ABRT"), (7, "BUS"), (8, "FPE"), (9, "KILL"),
    (10, "USR1"), (11, "SEGV"), (12, "USR2"), (13, "PIPE"), (14, "ALRM"), (15, "TERM"), (16, "STKFLT"), (17, "CHLD"),
    (18, "CONT"), (19, "STOP"), (20, "TSTP"), (21, "TTIN"), (22, "TTOU"), (23, "URG"), (24, "XCPU"), (25, "XFSZ"),
    (26, "VTALRM"), (27, "PROF"), (28, "WINCH"), (29, "IO"), (30, "PWR"), (31, "SYS"),
];

pub fn sig_num(s: &str) -> Option<i32> {
    if let Ok(n) = s.parse::<i32>() {
        return if (0..=64).contains(&n) { Some(n) } else { None };
    }
    let u = s.to_ascii_uppercase();
    let u = u.strip_prefix("SIG").unwrap_or(&u);
    if u == "EXIT" {
        return Some(0);
    }
    SIGNALS.iter().find(|(_, n)| *n == u).map(|(k, _)| *k)
}

pub fn sig_name(n: i32) -> Option<&'static str> {
    SIGNALS.iter().find(|(k, _)| *k == n).map(|(_, s)| *s)
}

// ------------------------------------------------------------------ command text for `jobs`

fn part_src(p: &WordPart, out: &mut String) {
    match p {
        WordPart::Lit(t) => out.push_str(t),
        WordPart::SQ(t) => {
            out.push('\'');
            out.push_str(t);
            out.push('\'');
        }
        WordPart::ExtQuote(raw, _) => out.push_str(raw),
        WordPart::DQ(v) => {
            out.push('"');
            for x in v {
                if let WordPart::SQ(text) = x {
                    for c in text.chars() {
                        if matches!(c, '"' | '\\' | '$' | '`') { out.push('\\'); }
                        out.push(c);
                    }
                } else {
                    part_src(x, out);
                }
            }
            out.push('"');
        }
        WordPart::Param(pe) => {
            if pe.unbraced && matches!(pe.sub, Subscript::None) && matches!(pe.op, ParamOp::Plain) {
                out.push('$');
                out.push_str(&pe.name);
            } else {
                out.push_str("${");
                match pe.op {
                    ParamOp::Length => out.push('#'),
                    ParamOp::Indirect | ParamOp::Keys => out.push('!'),
                    _ => {}
                }
                out.push_str(&pe.name);
                match &pe.sub {
                    Subscript::At => out.push_str("[@]"),
                    Subscript::Star => out.push_str("[*]"),
                    Subscript::Index(w) => { out.push('['); out.push_str(&word_src(w)); out.push(']'); }
                    Subscript::None => {}
                }
                match &pe.op {
                    ParamOp::Default(colon, w) | ParamOp::Assign(colon, w) | ParamOp::Error(colon, w) | ParamOp::Alt(colon, w) => {
                        if *colon { out.push(':'); }
                        out.push(match pe.op { ParamOp::Default(..) => '-', ParamOp::Assign(..) => '=', ParamOp::Error(..) => '?', _ => '+' });
                        out.push_str(&word_src(w));
                    }
                    ParamOp::RemPrefix(long, w) | ParamOp::RemSuffix(long, w) => {
                        let c = if matches!(pe.op, ParamOp::RemPrefix(..)) { '#' } else { '%' };
                        out.push(c);
                        if *long { out.push(c); }
                        out.push_str(&word_src(w));
                    }
                    ParamOp::Transform(c) => { out.push('@'); out.push(*c); }
                    _ => {}
                }
                out.push('}');
            }
        }
        WordPart::CmdSub(_) => out.push_str("$(...)"),
        WordPart::ProcSub(_, r) => out.push_str(if *r { "<(...)" } else { ">(...)" }),
        WordPart::Arith(w) => {
            out.push_str("$((");
            for x in &w.parts {
                part_src(x, out);
            }
            out.push_str("))");
        }
        WordPart::Tilde(u) => {
            out.push('~');
            out.push_str(u);
        }
    }
}

pub fn word_src(w: &Word) -> String {
    let mut s = String::new();
    for p in &w.parts {
        part_src(p, &mut s);
    }
    s
}

pub(crate) fn assign_src(a: &Assign) -> String {
    let mut s = a.name.clone();
    if let Some(ref idx) = a.index {
        s.push('[');
        s.push_str(&word_src(idx));
        s.push(']');
    }
    if a.append {
        s.push('+');
    }
    s.push('=');
    match &a.value {
        AssignValue::Scalar(w) => s.push_str(&word_src(w)),
        AssignValue::Array(ws) => {
            s.push('(');
            for (i, w) in ws.iter().enumerate() {
                if i > 0 { s.push(' '); }
                s.push_str(&word_src(w));
            }
            s.push(')');
        }
    }
    s
}

pub fn simple_cmd_src(sc: &SimpleCmd) -> String {
    let mut v: Vec<String> = sc.assigns.iter().map(assign_src).collect();
    for (i, word) in sc.words.iter().enumerate() {
        v.push(match sc.decl_assigns.iter().find(|(j, _)| *j == i) {
            Some((_, a)) => assign_src(a),
            None => word_src(word),
        });
    }
    v.join(" ")
}

pub fn cond_src(e: &CondExpr) -> String {
    fn render(e: &CondExpr) -> String {
        match e {
            CondExpr::And(a, b) => format!("{} && {}", render(a), render(b)),
            CondExpr::Or(a, b) => format!("{} || {}", render(a), render(b)),
            CondExpr::Not(a) => format!("! {}", render(a)),
            CondExpr::Word(w) => word_src(w),
            CondExpr::Unary(op, w) => format!("{} {}", op, word_src(w)),
            CondExpr::Binary(op, a, b) => format!("{} {} {}", word_src(a), op, word_src(b)),
        }
    }
    format!("[[ {} ]]", render(e))
}

pub fn arith_src(w: &Word) -> String {
    format!("(( {} ))", word_src(w).trim())
}

pub fn command_src(c: &Command) -> String {
    match c {
        Command::Simple(sc) => simple_cmd_src(sc),
        Command::Compound(Compound::Cond(e, _), _) => cond_src(e),
        Command::Compound(Compound::Arith(w, _), _) => arith_src(w),
        Command::Compound(..) => "{ ... }".into(),
        Command::FuncDef(n, _, src) => format!("{} () {}", n, src),
    }
}

pub fn andor_src(ao: &AndOr) -> String {
    let pl = |p: &Pipeline| {
        let s: Vec<String> = p.cmds.iter().map(|c| command_src(c)).collect();
        format!("{}{}", if p.negate { "! " } else { "" }, s.join(" | "))
    };
    let mut s = pl(&ao.first);
    for (op, p) in &ao.rest {
        s.push_str(match op {
            AndOrOp::And => " && ",
            AndOrOp::Or => " || ",
        });
        s.push_str(&pl(p));
    }
    s
}
