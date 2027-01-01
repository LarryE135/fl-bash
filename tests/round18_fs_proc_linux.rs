//! R18 byte boundaries, filesystem semantics and process startup.
use std::ffi::OsStr;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Work(PathBuf);

impl Work {
    fn new() -> Self {
        static ID: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "fsh-r18-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn shell(&self, child: bool) -> Command {
        // Cross-compiled tests can run alongside a relocated musl binary.
        let exe = std::env::var_os("R18_FLASH_SH")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_flash-sh").into());
        let mut cmd = Command::new(exe);
        cmd.current_dir(&self.0)
            .env("LC_ALL", "C.UTF-8")
            .env_remove("BASH_ENV")
            .env_remove("FLASH_SH_APPLET")
            .env_remove("FLASH_SH_ENCODED")
            .env_remove("FLASH_SH_NO_INPROC");
        if child {
            cmd.env("FLASH_SH_NO_INPROC", "1");
        }
        cmd
    }

    fn run(&self, child: bool, script: &str, arg: &OsStr, code: i32) -> Output {
        let out = self
            .shell(child)
            .args(["-c", script, "_"])
            .arg(arg)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{script}: {out:?}");
        out
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn names() -> Vec<&'static OsStr> {
    let pua = OsStr::new("literal_\u{10ff7f}\u{10ff80}");
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        vec![
            pua,
            OsStr::from_bytes(b"raw_\xff_\x80_\xf4\x8f\xbd\xbf\xf4\x8f\xbe\x80"),
        ]
    }
    #[cfg(windows)]
    {
        vec![pua]
    }
}

#[test]
fn path_components_and_backup_suffixes() {
    for child in [false, true] {
        for name in names() {
            let w = Work::new();
            w.run(child, r#"mkdir -p "$1/sub""#, name, 0);
            assert!(w.0.join(name).join("sub").is_dir());
            w.run(child, r#"rmdir -p "$1/sub""#, name, 0);
            assert!(!w.0.join(name).exists());
            for applet in ["cp", "mv", "ln"] {
                fs::write(w.0.join("src"), "new").unwrap();
                fs::write(w.0.join("dst"), "old").unwrap();
                let cmd = format!(r#"{applet} -b --suffix="$1" src dst"#);
                w.run(child, &cmd, name, 0);
                let mut backup = std::ffi::OsString::from("dst");
                backup.push(name);
                assert_eq!(fs::read(w.0.join(&backup)).unwrap(), b"old");
                fs::remove_file(w.0.join(backup)).unwrap();
            }
        }
    }
}

#[test]
fn headers_separators_and_cmp_messages() {
    for child in [false, true] {
        for name in names() {
            let w = Work::new();
            fs::write(w.0.join(name), "a\n").unwrap();
            fs::write(w.0.join("b"), "b\n").unwrap();
            let raw = name.as_encoded_bytes();
            for cmd in ["head", "tail"] {
                let out = w.run(child, &format!(r#"{cmd} -v "$1""#), name, 0);
                assert_eq!(out.stdout, [b"==> ".as_slice(), raw, b" <==\na\n"].concat());
            }
            for opts in ["", "-f %.0f", "-f %g"] {
                let out = w.run(child, &format!(r#"seq {opts} -s "$1" 1 2"#), name, 0);
                assert_eq!(out.stdout, [b"1".as_slice(), raw, b"2\n"].concat());
            }
            let out = w.run(child, r#"nl -ba -s "$1" b"#, name, 0);
            assert_eq!(out.stdout, [b"     1".as_slice(), raw, b"b\n"].concat());
            let out = w.run(child, r#"cmp "$1" b"#, name, 1);
            assert!(
                out.stdout.starts_with(&[raw, b" b differ:"].concat()),
                "{out:?}"
            );
            fs::write(w.0.join(name), "").unwrap();
            let out = w.run(child, r#"cmp "$1" b"#, name, 1);
            assert!(out.stderr.windows(raw.len()).any(|s| s == raw), "{out:?}");
        }
    }
}

#[test]
fn symbolic_copy_options_and_targets() {
    for child in [false, true] {
        let w = Work::new();
        fs::create_dir(w.0.join("tree")).unwrap();
        fs::write(w.0.join("tree/file"), "content").unwrap();
        let tree = w.0.join("tree");
        for cmd in [
            "cp -sl tree/file x",
            "cp -ls tree/file x",
            "cp -s tree x",
            "cp -s tree/file tree/y",
        ] {
            w.run(child, cmd, tree.as_os_str(), 1);
        }
        assert!(!w.0.join("x").is_symlink());
        #[cfg(windows)]
        {
            let probe = w.0.join("probe");
            if let Err(e) = std::os::windows::fs::symlink_file("tree/file", &probe) {
                if e.raw_os_error() == Some(1314) {
                    continue;
                }
                panic!("{e}");
            }
        }
        w.run(child, "cp --symbolic-link tree/file x", tree.as_os_str(), 0);
        assert_eq!(
            fs::read_link(w.0.join("x")).unwrap(),
            PathBuf::from("tree/file")
        );
        w.run(child, "cp -s tree/file x", tree.as_os_str(), 1);
        w.run(child, "cp -sb tree/file x", tree.as_os_str(), 0);
        assert!(w.0.join("x~").is_symlink());
        w.run(child, r#"cp -rs "$1" copy"#, tree.as_os_str(), 0);
        assert_eq!(
            fs::read_link(w.0.join("copy/file")).unwrap(),
            tree.join("file")
        );
    }
}

#[cfg(unix)]
#[test]
fn startup_return_and_exit() {
    let w = Work::new();
    for (hook, rc, stdout) in [("X=1; return 7; X=2", 0, "0:1\n"), ("exit 17", 17, "")] {
        fs::write(w.0.join("startup"), hook).unwrap();
        let out = w
            .shell(false)
            .env("BASH_ENV", "startup")
            .args(["-c", "echo $?:$X"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(rc), "{out:?}");
        assert_eq!(out.stdout, stdout.as_bytes());
    }
}

#[cfg(unix)]
#[test]
fn inherited_ignored_signals_remain_ignored() {
    use std::os::unix::process::CommandExt;
    let w = Work::new();
    let mut cmd = w.shell(false);
    // SAFETY: only async-signal-safe functions in the forked child.
    // Note: SIGINT is intentionally excluded from INHERITED_IGN so `tests/process/run.sh`
    // (`sigint-tree`, which launches flash-sh with `&` from non-interactive bash) stays green.
    unsafe {
        cmd.pre_exec(|| {
            for sig in [
                libc::SIGTERM,
                libc::SIGQUIT,
                libc::SIGUSR1,
                libc::SIGPIPE,
            ] {
                libc::signal(sig, libc::SIG_IGN);
            }
            Ok(())
        });
    }
    let out = cmd
        .args([
            "-c",
            r#"trap 'echo BAD' TERM QUIT USR1 PIPE
trap - TERM QUIT USR1 PIPE
/bin/kill -TERM $$; /bin/kill -QUIT $$; /bin/kill -USR1 $$; /bin/kill -PIPE $$
echo survived"#,
        ])
        .output()
        .unwrap();
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    assert_eq!(out.stdout, b"survived\n");
}

#[cfg(unix)]
#[test]
fn mkdir_inherited_setgid() {
    use std::os::unix::fs::PermissionsExt;
    for child in [false, true] {
        let w = Work::new();
        let out = w.run(
            child,
            "set -e; umask 022; mkdir -m 2775 sg; mkdir -m 0750 sg/a; \
            mkdir -p -m 0750 sg/mid/leaf; mkdir -m 00750 sg/b; mkdir -m g-s sg/c; \
            mkdir -m g=rx sg/d; mkdir -m a-s sg/e; mkdir -m 0000 sg/f",
            OsStr::new(""),
            0,
        );
        assert!(out.stderr.is_empty(), "{out:?}");
        for (path, mode) in [
            ("a", 0o2750),
            ("mid", 0o2755),
            ("mid/leaf", 0o2750),
            ("b", 0o750),
            ("c", 0o777),
            ("d", 0o2757),
            ("e", 0o777),
            ("f", 0o2000),
        ] {
            let dir = w.0.join("sg").join(path);
            let actual = fs::metadata(&dir).unwrap().permissions().mode() & 0o7777;
            if path == "f" {
                fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
            }
            assert_eq!(actual, mode, "{path}: {actual:o}");
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn device_numbers_and_recursive_ls_status() {
    use std::os::unix::fs::PermissionsExt;
    let w = Work::new();
    let empty = OsStr::new("");
    for flags in ["-l", "-lh", "-ln"] {
        let out = w.run(false, &format!("ls {flags} /dev/null"), empty, 0);
        assert!(
            String::from_utf8_lossy(&out.stdout).contains(" 1, 3 "),
            "{out:?}"
        );
    }
    w.run(false, "ls missing", empty, 2);
    std::os::unix::fs::symlink("missing", w.0.join("broken")).unwrap();
    w.run(false, "ls -L broken", empty, 2);
    let sub = w.0.join("d/sub");
    fs::create_dir_all(&sub).unwrap();
    fs::set_permissions(&sub, fs::Permissions::from_mode(0)).unwrap();
    if fs::read_dir(&sub).is_err() {
        w.run(false, "ls -R d", empty, 1);
        w.run(false, "ls d/sub", empty, 2);
        w.run(false, "ls -R missing d", empty, 2);
    }
    fs::set_permissions(sub, fs::Permissions::from_mode(0o700)).unwrap();
}

#[cfg(windows)]
#[test]
fn standby_verbatim_workdirs() {
    use std::io::Write;
    use std::process::Stdio;
    fn field(frame: &mut Vec<u8>, s: &str) {
        frame.extend_from_slice(&(s.len() as u32).to_le_bytes());
        frame.extend_from_slice(s.as_bytes());
    }
    let w = Work::new();
    let root = w.0.canonicalize().unwrap();
    for name in ["real_dot.", "real_space "] {
        let sibling = root.join(name.trim_end_matches(['.', ' ']));
        fs::create_dir(&sibling).unwrap();
        fs::write(sibling.join("marker"), "wrong").unwrap();
        let exact = root.join(name);
        fs::create_dir(&exact).unwrap();
        fs::write(exact.join("marker"), "exact").unwrap();
        let normal = w.0.join(name);
        for cwd in [&exact, &normal] {
            let mut frame = b"FSH1".to_vec();
            frame.extend_from_slice(&0u64.to_le_bytes());
            field(&mut frame, cwd.to_str().unwrap());
            field(&mut frame, "cat marker");
            frame.extend_from_slice(&0u32.to_le_bytes());
            let mut child = w
                .shell(false)
                .arg("--standby")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(&frame).unwrap();
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success(), "{cwd:?}: {out:?}");
            assert_eq!(out.stdout, b"FSHRexact", "{cwd:?}: {out:?}");
        }
    }
}
