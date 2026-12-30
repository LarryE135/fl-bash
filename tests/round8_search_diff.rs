//! End-to-end coverage for the shared search, file and pattern matchers.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

struct Work(PathBuf);
impl Work {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "flash-search-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn put(&self, path: &str, data: impl AsRef<[u8]>) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn run(&self, script: &str, rc: i32) -> Output {
        let out = Command::new(env!("CARGO_BIN_EXE_flash-sh"))
            .current_dir(&self.0)
            .env("LC_ALL", "C.UTF-8")
            .env_remove("FLASH_SH_NO_INPROC")
            .env_remove("FLASH_SH_APPLET")
            .args(["-c", script])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(rc), "{script}: {out:?}");
        out
    }

    fn check(&self, script: &str, rc: i32, expected: &[u8]) {
        let out = self.run(script, rc);
        assert!(out.stderr.is_empty(), "{script}: {out:?}");
        assert_eq!(out.stdout, expected, "{script}");
    }
}
impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn grep_pcre_reset_is_a_nonrepeatable_zero_width_assertion() {
    let w = Work::new();
    w.put("in", "a\nab\naé\n");
    for pattern in [r"ab\K?", r"é\K*", r"ab\K+", r"a\K{0,2}", r"a\Kb|x\K?"] {
        let out = w.run(&format!("grep -Pon --color=always '{pattern}' in"), 2);
        assert!(out.stdout.is_empty());
        assert_eq!(
            out.stderr,
            b"grep: quantifier does not follow a repeatable item\n"
        );
    }
    w.check(r"grep -Pox 'a\Kb' in", 0, b"b\n");
    w.check(r"LC_ALL=C grep -Po 'a\K.' in", 0, b"b\n\xc3\n");
    w.check(r"grep -Po 'a\K.' in", 0, "b\né\n".as_bytes());
    w.check(r"LC_ALL=C grep -Pox 'a\K.' in", 0, b"b\n");
    w.check(r"LC_ALL=C grep -Pox 'a\K..' in", 0, "é\n".as_bytes());
}

#[test]
fn grep_checks_anchors_and_locale_even_on_fast_paths() {
    let w = Work::new();
    w.put("f", "foobar\néfoo\nfooé\n");
    for opt in ["-l", "-El", "-Pl"] {
        w.check(&format!("grep {opt} '^foo$' f"), 1, b"");
    }
    for opt in ["-w", "-Fw", "-iw", "-Ew"] {
        w.check(
            &format!("LC_ALL=C grep {opt} foo f"),
            0,
            "éfoo\nfooé\n".as_bytes(),
        );
        w.check(&format!("grep {opt} foo f"), 1, b"");
    }
    w.put("f", "éÉД中文\n");
    w.check(
        "grep -E '^[[:lower:]][[:upper:]]+[[:alpha:]]+$' f",
        0,
        "éÉД中文\n".as_bytes(),
    );
    w.check("LC_ALL=C grep -E '^[[:alnum:]]+$' f", 1, b"");
    w.check(
        "[[ 'héllo 123' =~ ([[:alpha:]]+)' '([0-9]+) ]] && echo \"${BASH_REMATCH[1]}\"",
        0,
        "héllo\n".as_bytes(),
    );
    w.check(
        "shopt -s extglob; p='@([)]|a)'; n='!([)])'; [[ ')' == $p && x == $n && ')' != $n ]]",
        0,
        b"",
    );
}

#[test]
fn grep_probes_beyond_the_initial_buffer_and_in_count_workers() {
    let w = Work::new();
    let mut data = b"hit\n".to_vec();
    data.extend_from_slice(&b"xxxx\n".repeat(900_000));
    data.extend_from_slice(b"\0hit\n");
    w.put("late", data);
    for flags in ["-I", "-Il", "-Iq"] {
        w.check(&format!("grep {flags} hit late"), 1, b"");
    }
    w.check("grep -Ic hit late", 1, b"0\n");
    w.check("cat late | grep -Ic hit", 1, b"0\n");
    let out = w.run("grep '^hit$' late", 0);
    assert_eq!(out.stderr, b"grep: late: binary file matches\n");
    w.put("words", "éfoo\nfooé\n".repeat(360_000));
    w.check("LC_ALL=C grep -wc foo words", 0, b"720000\n");
}

#[test]
fn diff_includes_entire_ignored_change_runs_and_their_context() {
    let w = Work::new();
    w.put("a", "1\n2\n3\n# old\n5\n6\n");
    w.put("b", "1X\n2\n3\n# new\n5\n6\n");
    w.check(
        "diff -u -I '^#' -L A -L B a b",
        1,
        b"--- A\n+++ B\n@@ -1,6 +1,6 @@\n-1\n+1X\n 2\n 3\n-# old\n+# new\n 5\n 6\n",
    );
    w.check("diff -c -I '^#' -L A -L B a b", 1,
        b"*** A\n--- B\n***************\n*** 1,6 ****\n! 1\n  2\n  3\n! # old\n  5\n  6\n--- 1,6 ----\n! 1X\n  2\n  3\n! # new\n  5\n  6\n");
    w.put("a", "1\n2\n3\n\n\n5\n6\n");
    w.put("b", "1X\n2\n3\n5\n6\n");
    w.check(
        "diff -uB -L A -L B a b",
        1,
        b"--- A\n+++ B\n@@ -1,7 +1,5 @@\n-1\n+1X\n 2\n 3\n-\n-\n 5\n 6\n",
    );
}

#[test]
fn diff_missing_newlines_and_recursive_file_labels() {
    let w = Work::new();
    w.put("a", "1\n2\n3");
    w.put("b", "1\nX\n3");
    let out = w.run("diff -e a b", 2);
    assert_eq!(out.stdout, b"2c\nX\n.\n");
    assert_eq!(
        out.stderr,
        b"diff: a: No newline at end of file\n\ndiff: b: No newline at end of file\n\n"
    );
    assert!(w.run("diff -y -W 30 a b", 1).stdout.ends_with(b"3"));
    w.put("left/a", "a\n");
    w.put("right/b", "b\n");
    w.check(
        "diff -r --unidirectional-new-file left right",
        1,
        b"Only in left: a\ndiff -r --unidirectional-new-file left/b right/b\n0a1\n> b\n",
    );
    assert!(w
        .run("diff -ruN --label A --label B left right", 1)
        .stdout
        .starts_with(b"diff -ruN --label A --label B A B\n--- A\n+++ B\n"));
}

#[test]
fn diff_probes_only_the_first_4096_bytes_and_reads_crlf_excludes() {
    let w = Work::new();
    for offset in [4095, 4096, 5000] {
        let prefix = "a".repeat(offset);
        w.put("a", format!("{prefix}\0x\n"));
        w.put("b", format!("{prefix}\0y\n"));
        let out = w.run("diff a b", 1);
        assert_eq!(out.stdout.starts_with(b"1c1\n"), offset >= 4096);
    }
    #[cfg(windows)]
    {
        w.put("left/a.tmp", "1\n");
        w.put("right/a.tmp", "2\n");
        w.put("exclude", "*.tmp\r\n");
        w.check("diff -r -X exclude left right", 0, b"");
    }
}

#[test]
fn find_metadata_format_and_execdir_operands() {
    let w = Work::new();
    w.put("sub/f", "abc");
    w.check(
        r"find sub/f -printf '[%05s][%+04d]\n'",
        0,
        b"[    3][+000]\n",
    );
    assert!(w.run("find sub/f -ls", 0).stdout.ends_with(b" sub/f\n"));
    #[cfg(windows)]
    w.check(r"find sub/f -printf '%m %M\n'", 0, b"644 -rw-r--r--\n");
    let path = w.0.join("sub/f");
    fs::hard_link(&path, w.0.join("other")).unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH - Duration::from_millis(1250))
        .unwrap();
    w.check(
        r"TZ=UTC find sub/f -printf '%TF|%T@|%Y|%n\n'",
        0,
        b"1969-12-31|-1.2500000000|f|2\n",
    );
    w.check(
        r#"find ./ sub/ -maxdepth 0 -execdir sh -c 'test -f other && echo "$1"' _ {} \;"#,
        0,
        b"././\n./sub/\n",
    );
    assert_eq!(
        w.run("find sub -printf 'bad%'", 1).stderr,
        b"find: error: % at end of format string\n"
    );
}

#[cfg(windows)]
#[test]
fn find_exec_plus_chunks_windows_command_lines() {
    let w = Work::new();
    for i in 0..700 {
        w.put(
            &format!("long filename for CreateProcess command line limit {i:04}.txt"),
            "",
        );
    }
    w.check("find . -name '*.txt' -exec echo {} + | wc -l", 0, b"2\n");
    w.check(
        r#"FLASH_SH_NO_INPROC=1 find . -name '*.txt' -exec sh -c 'printf "%s\n" "$@"' _ {} + | wc -l"#,
        0,
        b"700\n",
    );
}

#[test]
fn xargs_records_continuations_tracing_and_process_slots() {
    let w = Work::new();
    w.put("input", b"a b\0c\0");
    let out = w.run("xargs -0 -t -L 1 echo <input", 0);
    assert_eq!(out.stdout, b"a b\nc\n");
    assert_eq!(out.stderr, b"echo 'a b'\necho c\n");
    w.put("input", "a \n\nb\n");
    w.check("xargs -L 1 echo <input", 0, b"a b\n");
    w.put("input", "a\\\nb\n");
    w.check(r"xargs -I {} printf '<%s>\n' '{}' <input", 0, b"<a\nb>\n");
    w.put("input", "END\nother\n");
    w.check("xargs -L 1 -E END echo HIT <input", 0, b"HIT\n");
    w.check("xargs -r -L 1 -E END echo HIT <input", 0, b"");
    assert!(!w.run("xargs -I '' echo hi <input", 1).stderr.is_empty());
    let out = w.run(
        r#"xargs -P 2 --process-slot-var=SLOT -n 1 sh -c 'echo "$SLOT:$1"' _ <input"#,
        0,
    );
    let mut values = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|s| {
            let (slot, arg) = s.split_once(':').unwrap();
            assert!(matches!(slot, "0" | "1"));
            arg.to_owned()
        })
        .collect::<Vec<_>>();
    values.sort();
    assert_eq!(values, ["END", "other"]);
}

#[test]
fn sed_first_mapping_input_terminators_and_list_widths() {
    let w = Work::new();
    w.put("a", "a");
    w.put("b", "b");
    w.put("c", "é");
    for mode in ["", "-u"] {
        w.check(&format!("sed {mode} 'y/aa/xy/' a"), 0, b"x");
        w.check(&format!("sed {mode} 'y/éé/ab/' c"), 0, b"a");
        w.check(&format!(r"sed {mode} 'y/a/\n/' a b"), 0, b"\n\nb");
    }
    w.put("a", "abcdefghij\n");
    w.put("tab", "\t\n");
    w.check("sed -nl2 l tab", 0, b"\\\n\\t$\n");
    for flag in ["-l 5", "--line-length=5"] {
        w.check(&format!("sed -n {flag} l a"), 0, b"abcd\\\nefgh\\\nij$\n");
    }
}
