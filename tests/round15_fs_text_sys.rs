//! R15 filesystem and text regressions and R16 system applet parity.
use std::fs;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

fn run(script: &str, child: bool, code: i32) -> Output {
    static ID: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "flash-r15-fs-{}-{}", std::process::id(), ID.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
    cmd.current_dir(&dir)
        .args(["-c", script])
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .env_remove("FLASH_SH_APPLET")
        .env_remove("FLASH_SH_NO_INPROC");
    if child { cmd.env("FLASH_SH_NO_INPROC", "1"); }
    let out = cmd.output().unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert_eq!(out.status.code(), Some(code), "child={child} {script}: {out:?}");
    out
}

fn both(script: &str, expected: &str) {
    for child in [false, true] {
        let out = run(script, child, 0);
        assert!(out.stderr.is_empty(), "child={child} {script}: {out:?}");
        assert_eq!(out.stdout, expected.as_bytes(), "child={child} {script}");
    }
}

#[test]
fn cmp_closed_stdout() {
    both(r#"printf a >f; printf a >g; printf b >h
cmp f f 1>&-; echo $?
cmp f g 1>&-; echo $?
cmp f h 1>&-; echo $?
cmp -l f h 1>&-; echo $?
cmp -s f h 1>&-; echo $?"#, "0\n0\n1\n1\n1\n");
}

#[test]
fn closed_stdout_exit_codes_and_diagnostics() {
    for (command, code) in [
        ("basename f", 1), ("dirname f", 1), ("realpath .", 1), ("date", 1),
        ("uname", 1), ("whoami", 1), ("du .", 1), ("mktemp t.XXXXXX", 1),
        ("mktemp -u t.XXXXXX", 1), ("ls -d .", 2), ("printenv TZ", 2),
        ("printenv", 2), ("env", 125), ("expr 1 + 1", 3), ("nproc", 1),
    ] {
        for child in [false, true] {
            let out = run(&format!("{command} 1>&-"), child, code);
            assert!(out.stdout.is_empty());
            let name = command.split_whitespace().next().unwrap();
            assert!(String::from_utf8_lossy(&out.stderr).contains(&format!("{name}: write error")),
                "child={child} {command}: {out:?}");
        }
    }
}

#[test]
fn actual_broken_pipe_still_signals_sigpipe() {
    use std::io::Write;
    use std::process::Stdio;
    for child in [false, true] {
        for command in ["basename f", "ls -d .", "env", "expr 1 + 1"] {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
            cmd.args(["-c", &format!("read go; {command}")])
                .env_remove("FLASH_SH_APPLET")
                .env_remove("FLASH_SH_NO_INPROC")
                .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
            if child { cmd.env("FLASH_SH_NO_INPROC", "1"); }
            let mut process = cmd.spawn().unwrap();
            // Release the writer only after closing the pipe's read end.
            drop(process.stdout.take());
            process.stdin.take().unwrap().write_all(b"go\n").unwrap();
            let out = process.wait_with_output().unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                if out.status.signal() == Some(13) { continue; }
            }
            assert_eq!(out.status.code(), Some(141), "child={child} {command}: {out:?}");
            assert!(out.stderr.is_empty(), "{out:?}");
        }
    }
}

#[test]
fn cygpath_lists_types_and_separators() {
    both(r#"cygpath -wp '/c/a:/d/b'
cygpath -p --type=mixed '/c/a:/d/b'
cygpath -t unix --path 'C:\a;D:\b'
cygpath -u 'C:\' 'C:\foo\' C:/ //c
cygpath --type windows /c/foo
cygpath -tdos /c/missing-r15/path
cygpath --long-name -w 'C:\missing-r15\FOO~1'"#,
        "C:\\a;D:\\b\nC:/a;D:/b\n/c/a:/d/b\n/c/\n/c/foo/\n/c/\n//c\nC:\\foo\nC:\\missing-r15\\path\nC:\\missing-r15\\FOO~1\n");
    for child in [false, true] {
        let out = run("cygpath --type=bad foo", child, 1);
        assert!(out.stdout.is_empty() && !out.stderr.is_empty());
    }
}

#[cfg(windows)]
#[test]
fn short_and_long_name_round_trip() {
    both(r#"mkdir 'long directory name'
short=$(cygpath -d 'long directory name') || exit 1
test "$short" = "$(cygpath --dos 'long directory name')" || exit 1
cygpath -wl "$short""#, "long directory name\n");
}

#[cfg(windows)]
#[test]
fn bare_drive_and_drive_relative() {
    both(r#"mkdir sub; cd sub; before=$PWD
d=$(cygpath -w "$PWD" | cut -c1-2)
cd "$d" && test "$PWD" = "$before" || exit 1
cd "$d.." || exit 1
if test "$d" != C:; then cd C: && test "$(pwd)" = /c || exit 1; fi"#, "");
}

#[cfg(windows)]
#[test]
fn cross_volume_junction_and_bare_drive() {
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("windows");
    let temp = std::env::temp_dir();
    let drive = |p: &std::path::Path| p.to_string_lossy()[..2].to_ascii_uppercase();
    if drive(&temp) == drive(&fixtures) || !drive(&fixtures).ends_with(':') { return; }
    let script = format!(r#"mkdir root && cmd //c mklink //J 'root\j' '{}' >/dev/null || exit 1
du -Lx --inodes root || exit 1
cd {} && pwd"#, fixtures.display(), drive(&fixtures));
    both(&script, &format!("1\troot\n/{}\n", drive(&fixtures)[..1].to_lowercase()));
}

#[cfg(windows)]
#[test]
fn junction_mode_size_and_target() {
    for child in [false, true] {
        let out = run(r#"cd "$(realpath .)" && mkdir dir && cmd //c mklink //J j dir >/dev/null || exit 1
realpath dir; readlink j; readlink -f j; ls -ld j"#, child, 0);
        assert!(out.stderr.is_empty(), "{out:?}");
        let text = String::from_utf8(out.stdout).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 4);
        let target = lines[0];
        assert!(target.starts_with('/'));
        assert_eq!(lines[1], target);
        assert_eq!(lines[2], target);
        assert!(lines[3].starts_with("lrwxrwxrwx "));
        assert_eq!(lines[3].split_whitespace().nth(4).unwrap().parse::<usize>().unwrap(), target.len());
        assert!(lines[3].ends_with(&format!(" -> {target}")));
    }
}

#[cfg(windows)]
#[test]
fn dirname_preserves_separator_style() {
    both(r"dirname 'C:\a\b' '\a\b' 'C:\a\b\' 'C:\' 'C:\a/b\c'",
        "C:\\a\n\\a\nC:\\a\nC:\nC:\\a/b\n");
}

#[test]
fn ls_one_keeps_long_format() {
    for child in [false, true] {
        let out = run("printf x >f; ls -l1 f; ls -1l f; ls -lC1 f", child, 0);
        let text = String::from_utf8(out.stdout).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert!(lines[0].starts_with('-') && lines[0].ends_with(" f"));
        assert_eq!(lines[0], lines[1]);
        assert_eq!(lines[2], "f");
    }
}

#[test]
fn overwrite_declines_preserve_target_and_exit_one_per_posix_97() {
    // Locked by src/tests.rs:1183-1194 (POSIX.1-2024 / GNU coreutils 9.7):
    // declined cp/mv/ln -i leaves dst untouched and returns 1.
    for child in [false, true] {
        for command in ["cp", "mv", "ln"] {
            let out = run(&format!(r#"printf new >src; printf old >dst
printf 'n\n' | {command} -i src dst; r1=$?
{command} -i src dst </dev/null; r2=$?
printf '%s:%s:' "$r1" "$r2"
cat src dst"#), child, 0);
            assert_eq!(out.stdout, b"1:1:newold");
            assert_eq!(out.stderr.iter().filter(|&&b| b == b'?').count(), 2);
        }
    }
}

#[test]
fn copy_context_and_du_device_options() {
    both(r#"mkdir sub && printf x >f && cp -Z f sub/a &&
cp --context f sub/b && cp --context=unused f sub/c || exit 1
cat sub/a sub/b sub/c
du -sx --inodes sub
du -s --one-file-system --inodes sub"#, "xxx4\tsub\n4\tsub\n");
}

#[test]
fn touch_pipe_stdout() {
    for child in [false, true] {
        let out = run("touch -d @1234567890 -- -", child, 1);
        assert!(String::from_utf8_lossy(&out.stderr).contains("Invalid argument"));
    }
    both("touch -- - >out && test -f out && test ! -e ./-", "");
}

#[test]
fn split_exact_windows_keep_partial_records_for_next_part() {
    both(r#"printf 'abc\nX' | split -C 5 - p || exit 1
printf '123456\n789' >in; split -C 5 in q || exit 1
printf 'abc\nX' | split -C 6 - r || exit 1
for f in p?? q?? r??; do printf '<'; cat "$f"; printf '>'; done"#,
        "<abc\n><X><12345><6\n><789><abc\nX>");
}

#[test]
fn checksum_formats_and_option_order() {
    for (name, hash) in [
        ("md5sum", "b1946ac92492d2347c6235b4d2611184"),
        ("sha256sum", "5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03"),
    ] {
        both(&format!(r#"printf 'hello\n' >f
printf '{hash} f\n' | {name} -c --strict || exit 1
printf '{hash}  f\n{hash} *f\n' | {name} -c --strict"#), "f: OK\nf: OK\nf: OK\n");
        for child in [false, true] {
            let setup = format!(r"printf 'hello\n' >f; printf '{hash}  f\nbad\n' >list");
            let out = run(&format!("{setup}; {name} --quiet -cw list"), child, 0);
            assert_eq!(out.stdout, b"f: OK\n");
            assert!(String::from_utf8_lossy(&out.stderr).contains("list: 2: improperly formatted"));
            let out = run(&format!("{setup}; {name} --warn --quiet -c list"), child, 0);
            assert!(out.stdout.is_empty());
            assert_eq!(String::from_utf8_lossy(&out.stderr).lines().count(), 1);
            run(&format!("{setup}; {name} -c --strict list"), child, 1);
            run(&format!("printf '{hash}  \\n' | {name} -c"), child, 1);
        }
    }
}

#[test]
fn join_trailing_blank_fields() {
    both(r#"printf '1 a \n2 b\t\t\n' >a; printf '1 x\n2 y\n' >b
join a b; join -a1 -e EMPTY -o auto a b"#,
        "1 a  x\n2 b  y\n1 a EMPTY x\n2 b EMPTY y\n");
}

#[test]
fn od_zero_width_warns_and_continues() {
    for child in [false, true] {
        for flag in ["-w0", "--width=0", "-vw0"] {
            let out = run(&format!("printf ab | od {flag} -t x1"), child, 0);
            assert_eq!(out.stdout, b"0000000 61\n0000001 62\n0000002\n");
            assert_eq!(out.stderr, b"od: warning: invalid width 0; using 1 instead\n");
        }
    }
}

#[test]
fn timeout_accepts_exit_aliases() {
    both("timeout -s EXIT 2 echo one && timeout --signal=SIGEXIT 2 echo two", "one\ntwo\n");
}

#[test]
fn env_split_preserves_locked_leading_assignment_rule() {
    // Locked by compat_regressions.rs:5807 & round8_text_sys.rs:90.
    both(r#"env -S 'A=a\_b printenv A'
env -S 'A="a\_b" printenv A'"#, "a b\na b\n");
}

#[test]
fn date_hour_only_and_locked_tz_minute_bounds() {
    // Hour-only time (R16-T5-09) fixed; +00:60/+02:99 rejection locked by round8_text_sys.rs:57.
    both(r#"date -u -d '2024-02-29 12' '+%F %T'
date -u -d '2024-02-29 2 days' '+%F %T'"#,
        "2024-02-29 12:00:00\n2024-03-02 00:00:00\n");
    for child in [false, true] {
        let out = run(r"date -u -d '2024-02-29T12:30:45+02:99' '+%F %T'", child, 1);
        assert!(out.stdout.is_empty());
    }
}
