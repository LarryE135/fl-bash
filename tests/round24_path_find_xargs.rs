//! Round 24 native paths, find formatting and xargs batch boundaries.
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Work(PathBuf);

impl Work {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "flash-r24-pfx-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn check(&self, script: &str, input: &[u8], rc: i32, stdout: &str, stderr: &str) {
        for child in [false, true] {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
            cmd.current_dir(&self.0)
                .args(["-c", script])
                .env("LC_ALL", "C")
                .env_remove("BASH_ENV")
                .env_remove("FLASH_SH_APPLET")
                .env_remove("FLASH_SH_ENCODED")
                .env_remove("FLASH_SH_NO_INPROC")
                .env_remove("MSYS_NO_PATHCONV")
                .env_remove("MSYS2_ARG_CONV_EXCL")
                .env_remove("MSYS2_ENV_CONV_EXCL")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            if child {
                cmd.env("FLASH_SH_NO_INPROC", "1");
            }
            let mut process = cmd.spawn().unwrap();
            if let Err(err) = process.stdin.take().unwrap().write_all(input) {
                assert_eq!(err.kind(), ErrorKind::BrokenPipe, "{script}: {err}");
            }
            let out = process.wait_with_output().unwrap();
            let context = format!("child={child} {script} input={input:?} {out:?}");
            assert_eq!(out.status.code(), Some(rc), "{context}");
            assert_eq!(out.stdout, stdout.as_bytes(), "{context}");
            assert_eq!(out.stderr, stderr.as_bytes(), "{context}");
        }
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(windows)]
#[test]
fn mixed_native_drive_arguments_and_environment_stay_literal() {
    let w = Work::new();
    fs::write(
        w.0.join("show.cmd"),
        "@echo %B3ARG%\r\n@set args=%*\r\n@echo %args:\"=%\r\n",
    )
    .unwrap();
    w.check(
        r"B3ARG='/c/q;D:/r' ./show.cmd '/c/q;D:/r' '-I/c/q;D:/r/sub' '--dir=/c/q;D:\r'
B3ARG='/c/a:/d' ./show.cmd /c/a:/d -I/c/a:/d/b '/c/q:D:/r' 'D:/r:/c/a'",
        b"",
        0,
        &r"/c/q;D:/r
/c/q;D:/r -I/c/q;D:/r/sub --dir=/c/q;D:\r
C:\a;D:\
C:\a;D:\ -IC:\a;D:\b /c/q:D:/r D:/r:/c/a
"
        .replace('\n', "\r\n"),
        "",
    );
}

#[cfg(windows)]
#[test]
fn cygpath_normalizes_native_drive_paths_without_absolute_flag() {
    let w = Work::new();
    fs::create_dir_all(w.0.join("work/dir")).unwrap();
    w.check(
        r"cygpath -u 'C:\a\..\b' 'C:\a\..' 'C:\a\..\' 'C:\..\b\'
cygpath -m 'C:\a\..\b' 'C:/a/./../b/'
cygpath -up 'C:\a\..\b;D:\x\..\y'
cd work && cygpath -m ../work/dir/../file './dir/space name'
cygpath -w ./dir/file
cygpath -u ./dir/file",
        b"",
        0,
        "/c/b\n/c\n/c/\n/c/b/\nC:/b\nC:/b/\n/c/b:/d/y\nfile\ndir/space name\ndir\\file\n./dir/file\n",
        "",
    );
}

#[test]
fn find_metadata_precision_truncates_digits() {
    let w = Work::new();
    fs::write(w.0.join("blank"), b"").unwrap();
    fs::write(w.0.join("data"), [0; 1024]).unwrap();
    w.check(
        r"find blank -printf '%.3b|%.3k|%.3n|%.0n|%.0i|%.0b|%.0k|%5.2n|%-3.2n|\n'
find data -printf '%.2s|%.5s|%.0s\n'
find data -printf '%010s\n'
find data -printf '%05.2s\n'",
        b"",
        0,
        "0|0|1|||||    1|1  |\n10|1024|\n0000001024\n   10\n",
        "",
    );
}

#[test]
fn find_time_percent_is_a_literal() {
    Work::new().check(
        "find . -maxdepth 0 -printf '%A%|%C%|%T%|%%'",
        b"",
        0,
        "%|%|%|%",
        "",
    );
}

#[test]
fn find_basename_keeps_only_one_final_slash() {
    let w = Work::new();
    fs::create_dir(w.0.join("single")).unwrap();
    w.check(
        r"find single single/ single// ./single/// -maxdepth 0 -printf '%f|%p\n'
find single/ -maxdepth 0 -printf '%h'",
        b"",
        0,
        "single|single\nsingle/|single/\nsingle/|single//\nsingle/|./single///\nsingle",
        "",
    );
}

#[test]
fn xargs_unmatched_quote_discards_only_unfinished_line_batches() {
    let w = Work::new();
    let single = "xargs: unmatched single quote; by default quotes are special to xargs unless you use the -0 option\n";
    w.check("xargs -L1 echo", b"a 'b\n", 1, "", single);
    w.check("xargs -L2 echo", b"a\nb\nc\nd 'e\n", 1, "a b\n", single);
    w.check("xargs -P2 -L2 echo", b"a\nb\nc\n'd\n", 1, "a b\n", single);
    w.check(
        "xargs -L1 echo",
        b"a\nb \"c\n",
        1,
        "a\n",
        &single.replace("single", "double"),
    );
    w.check("xargs echo", b"a 'b\n", 1, "a\n", single);
}

const TOO_LONG: &str = "xargs: argument line too long\n";

#[test]
fn xargs_exit_on_size_checks_single_item_before_dispatch() {
    let w = Work::new();
    w.check("xargs -s8 -x echo", b"a bbb\n", 1, "", TOO_LONG);
    w.check("xargs -s8 -x echo", b"a b ccc\n", 1, "a\n", TOO_LONG);
    w.check("xargs -s8 -x echo", b"a bb\n", 0, "a\nbb\n", "");
    w.check("xargs -s8 echo", b"a bbb\n", 1, "a\n", TOO_LONG);
    w.check(
        "xargs -s8 -n2 -x echo",
        b"a b\n",
        1,
        "",
        "xargs: argument list too long\n",
    );
}

#[test]
fn xargs_replacement_checks_record_and_command_independently() {
    let w = Work::new();
    let cmd = "xargs -s8 -I{} echo ok";
    w.check(cmd, b"0123456789\n", 1, "", TOO_LONG);
    w.check(cmd, b"1234567\n12345678\n", 1, "ok\n", TOO_LONG);
    w.check(cmd, b" '1234567'\n", 0, "ok\n", "");
    w.check(cmd, "éééé\n".as_bytes(), 1, "", TOO_LONG);
    w.check("xargs -s8 -I{} echo {}", b"abc\n", 1, "", TOO_LONG);
    w.check("xargs -0 -s8 -I{} echo ok", b"12345678\0", 1, "", TOO_LONG);
    w.check("xargs -d, -s8 -I{} echo ok", b"12345678,", 1, "", TOO_LONG);
}

#[test]
fn xargs_warns_on_batch_option_overrides() {
    let w = Work::new();
    for (flags, old, new, out) in [
        ("-n2 -I{}", "--max-args", "--replace/-I/-i", "a b\n"),
        ("-I{} -n2", "--replace", "--max-args/-n", "{} a b\n"),
        ("-L1 -n2", "--max-lines", "--max-args/-n", "{} a b\n"),
        ("-n2 -L1", "--max-args", "-L", "{} a b\n"),
        ("-L1 -i", "--max-lines", "--replace/-I/-i", "a b\n"),
        (
            "--replace --max-lines=1",
            "--replace",
            "--max-lines/-l",
            "{} a b\n",
        ),
    ] {
        let warning = format!("xargs: warning: options {old} and {new} are mutually exclusive, ignoring previous {old} value\n");
        w.check(
            &format!("xargs {flags} echo {{}}"),
            b"a b\n",
            0,
            out,
            &warning,
        );
    }
    w.check("xargs -I{} -n1 echo {}", b"a b\n", 0, "a b\n", "");
    w.check("xargs -L1 -l2 echo", b"a\nb\n", 0, "a b\n", "");
}

#[test]
fn xargs_warns_when_delimiter_disables_eof() {
    let w = Work::new();
    let warning = "xargs: warning: the -E option has no effect if -0 or -d is used.\n\n";
    w.check("xargs -0 -E X echo", b"a\0X\0b\0", 0, "a X b\n", warning);
    w.check("xargs -E X -d, echo", b"a,X,b,", 0, "a X b\n", warning);
    w.check("xargs -E X -e -0 echo", b"a\0X\0b\0", 0, "a X b\n", "");
}
