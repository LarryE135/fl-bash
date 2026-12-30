//! Round 10 regressions for search, streaming filters and side-by-side diff.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Work(PathBuf);

impl Work {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "flash-r10-search-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn put(&self, file: &str, data: impl AsRef<[u8]>) {
        let path = self.0.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn run(&self, cmd: &str, code: i32) -> Output {
        let out = Command::new(env!("CARGO_BIN_EXE_flash-sh"))
            .current_dir(&self.0)
            .env("LC_ALL", "C.UTF-8")
            .env("TZ", "UTC")
            .env_remove("FLASH_SH_NO_INPROC")
            .env_remove("FLASH_SH_APPLET")
            .args(["-c", cmd])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{cmd}: {out:?}");
        out
    }

    fn check(&self, cmd: &str, code: i32, expected: impl AsRef<[u8]>) {
        let out = self.run(cmd, code);
        assert!(out.stderr.is_empty(), "{cmd}: {out:?}");
        assert_eq!(out.stdout, expected.as_ref(), "{cmd}: {out:?}");
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn delete_skips_dot_but_rejects_final_dot_components() {
    let w = Work::new();
    w.put("sub/nested/file", "");
    w.check("find . -delete", 0, "");
    assert!(w.0.is_dir() && !w.0.join("sub").exists());
    for root in ["sub/.", "sub/./", "sub/nested/.."] {
        w.put("sub/nested/file", "");
        let out = w.run(&format!("find {root} -delete"), 1);
        assert!(String::from_utf8_lossy(&out.stderr).contains("Invalid argument"));
        assert!(w.0.join("sub").is_dir());
    }
}

#[test]
fn find_dirname_trims_trailing_separators() {
    let w = Work::new();
    w.put("a/b/f", "");
    w.put("file", "");
    w.check(
        "find a/b/ a/b// / /// /tmp/ file -maxdepth 0 -printf '<%h>'",
        0,
        "<a><a><><><><.>",
    );
}

#[test]
fn find_file_identity_and_unsigned_inode_comparisons() {
    let w = Work::new();
    w.put("a", "same");
    w.put("b", "same");
    fs::hard_link(w.0.join("a"), w.0.join("c")).unwrap();
    w.check("find a b c -samefile a", 0, "a\nc\n");
    w.check("find a b c -inum $(find a -printf %i)", 0, "a\nc\n");
    w.check("find a -inum +0 -inum -18446744073709551615", 0, "a\n");
    w.check("find a -inum -0", 0, "");
    w.run("find a -inum 1.2", 1);
    w.run("find a -samefile missing", 1);
}

#[test]
fn find_access_and_change_time_formats() {
    let w = Work::new();
    w.put("f", "");
    let file = fs::File::options().write(true).open(w.0.join("f")).unwrap();
    file.set_times(
        fs::FileTimes::new()
            .set_accessed(std::time::UNIX_EPOCH + std::time::Duration::new(10, 123456000)),
    )
    .unwrap();
    drop(file);
    w.check(
        "find f -printf '%A@|%AF|%AT|%a'",
        0,
        "10.1234560000|1970-01-01|00:00:10.1234560000|Thu Jan  1 00:00:10.1234560000 1970",
    );
    let out = w.run("find f -printf '%C@|%CF|%CT|%c'", 0);
    let text = String::from_utf8(out.stdout).unwrap();
    let fields: Vec<_> = text.split('|').collect();
    assert_eq!(fields.len(), 4);
    assert!(fields[0].parse::<f64>().unwrap() > 0.0);
    assert_eq!(fields[1].len(), 10);
    assert_eq!(fields[2].len(), 19);
    assert!(fields[3].contains(fields[2]));
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = w.0.join("f").metadata().unwrap();
        assert_eq!(fields[0], format!("{}.{:09}0", m.ctime(), m.ctime_nsec()));
    }
}

#[test]
fn xargs_high_exits_keep_processing_batches() {
    let w = Work::new();
    for code in [129, 137, 143, 254] {
        w.check(
            &format!("echo a b | xargs -n1 awk 'BEGIN{{print ARGV[1]; exit {code}}}'"),
            123,
            "a\nb\n",
        );
        w.check(
            &format!(r#"echo a b | xargs -n1 bash -c 'echo "$1"; exit {code}' _"#),
            123,
            "a\nb\n",
        );
    }
    let out = w.run(
        "echo a b | xargs -n1 awk 'BEGIN{print ARGV[1]; exit 255}'",
        124,
    );
    assert_eq!(out.stdout, b"a\n");
}

#[test]
fn xargs_external_arg_file_descriptor() {
    let w = Work::new();
    w.put("items", "a b\n");
    w.check(
        r"xargs -a /dev/fd/3 printf '<%s>\n' 3<items",
        0,
        "<a>\n<b>\n",
    );
    w.check(
        r#"xargs -a /dev/fd/3 bash -c 'echo "$@"' _ 3<items"#,
        0,
        "a b\n",
    );
}

#[test]
fn sed_print_order_and_duplicate_flags() {
    let w = Work::new();
    for (flags, expected) in [
        ("pe", "echo HI\n"),
        ("ep", "HI\n"),
        ("epe", "HI\n"),
        ("pee", "echo HI\n"),
    ] {
        w.check(
            &format!("echo a | sed -n 's/a/echo HI/{flags}'"),
            0,
            expected,
        );
    }
    for flags in ["pp", "pep", "epep"] {
        let out = w.run(&format!("echo a | sed -n 's/a/echo HI/{flags}'"), 1);
        assert!(String::from_utf8_lossy(&out.stderr).contains("multiple"));
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn sed_backreferences_obey_locale() {
    let w = Work::new();
    w.check(r"echo éaa | LC_ALL=C sed -E 's/\<(a)\1/X/'", 0, "éX\n");
    w.check(r"echo éaa | sed -E 's/\<(a)\1/X/'", 0, "éaa\n");
    w.check(
        r"echo éé | LC_ALL=C sed -E 's/([[:alpha:]])\1/X/'",
        0,
        "éé\n",
    );
    w.check(r"echo éé | sed -E 's/([[:alpha:]])\1/X/'", 0, "X\n");
}

#[test]
fn sed_quit_preserves_seekable_stdin_and_lookahead() {
    let w = Work::new();
    w.put("in", "one\ntwo\nthree\n");
    for script in ["1p;1q", "1p;1Q", "$!p;Q", "$!p;q"] {
        w.check(
            &format!("{{ sed -n '{script}'; IFS= read -r x; echo \"[$x]\"; cat; }} <in"),
            0,
            "one\n[two]\nthree\n",
        );
    }
    w.put("in", "one\ntwo");
    w.check("{ sed -n '$!p;Q'; cat; } <in", 0, "one\ntwo");
}

#[test]
fn grep_shorthand_range_endpoints_and_multiline_vm() {
    let w = Work::new();
    for pat in [
        r"\w-z", r"\d-9", r"\s-x", r"a-\w", r"a-\d", r"a-\s", r"\W-Z", r"a-\D",
    ] {
        let out = w.run(&format!(r"echo z | grep -P '[{pat}]+'"), 2);
        assert!(String::from_utf8_lossy(&out.stderr).contains("invalid range in character class"));
    }
    for pat in [r"\w-", r"-\w", r"\w\-z", r"a-z\d"] {
        w.check(&format!(r"echo z | grep -P '[{pat}]+'"), 0, "z\n");
    }
    w.check(r"printf 'a\nb\0' | grep -Pz '(?m)(?=b)^b'", 0, b"a\nb\0");
}

#[test]
fn awk_getline_checks_array_at_eof() {
    let w = Work::new();
    w.put("empty", "");
    for source in ["", " < \"empty\""] {
        let out = w.run(
            &format!("awk 'BEGIN{{a[1]=1; getline a{source}}}' <empty"),
            2,
        );
        assert!(String::from_utf8_lossy(&out.stderr).contains("scalar context"));
    }
    w.check("awk 'BEGIN{print (getline x)}' <empty", 0, "0\n");
}

#[test]
fn diff_side_by_side_uses_display_columns() {
    let w = Work::new();
    for (input, expected) in [
        ("éééééé", "ééééé"),
        ("a界界x", "a界界"),
        ("a界b界", "a界b"),
        ("e\u{301}1234x", "e\u{301}1234"),
    ] {
        w.put("a", format!("{input}\n"));
        w.check("diff -y -W21 a a", 0, format!("{expected}\t\t{expected}\n"));
    }
    w.put("a", "éé\tééé\n");
    w.check("diff -y -W24 a a", 0, "éé\téé\téé\téé\n");
}

#[test]
fn diff_ignored_blanks_pair_with_the_rest_of_the_common_block() {
    let w = Work::new();
    w.put("a", "a\n\nb\n");
    w.put("b", "a\nb\n");
    w.check("diff -y -W30 -B a b", 0, "a\t\ta\n\t\tb\nb\t      (\n");
    w.check("diff -y -W30 -B b a", 0, "a\t\ta\nb\n\t      )\tb\n");
    w.check("diff -y -W30 -B --suppress-common-lines a b", 0, "");
    w.check(
        "diff -y -W30 -B --left-column a b",
        0,
        "a\t      (\n\t      (\nb\t      (\n",
    );
}

#[test]
fn diff_brief_size_shortcut_respects_normalization() {
    let w = Work::new();
    w.put("l/f", "abc\n");
    w.put("r/f", "ab c\n");
    w.check("diff -rq l r", 1, "Files l/f and r/f differ\n");
    w.check("diff -rqw l r", 0, "");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(w.0.join("l/f"), fs::Permissions::from_mode(0)).unwrap();
        w.check("diff -rq l r", 1, "Files l/f and r/f differ\n");
    }
}

#[cfg(unix)]
#[test]
fn unix_raw_names_round_trip_across_recursive_applets() {
    use std::os::unix::ffi::OsStrExt;
    let w = Work::new();
    let name = std::ffi::OsStr::from_bytes(b"a\xff");
    for (dir, text) in [("l", "hit\n"), ("r", "miss\n")] {
        fs::create_dir(w.0.join(dir)).unwrap();
        fs::write(w.0.join(dir).join(name), text).unwrap();
    }
    w.check("find l -type f -print0", 0, b"l/a\xff\0");
    w.check("find l -type f -printf '%P:%s'", 0, b"a\xff:4");
    w.check("grep -rlZ hit l", 0, b"l/a\xff\0");
    w.check("grep -rn hit l", 0, b"l/a\xff:1:hit\n");
    w.check("diff -rq l r", 1, b"Files l/a\xff and r/a\xff differ\n");
    w.check(
        r"diff -q l $'r/a\xff'",
        1,
        b"Files l/a\xff and r/a\xff differ\n",
    );
    std::os::unix::fs::symlink(name, w.0.join("l/link")).unwrap();
    w.check("find l/link -printf '%l'", 0, b"a\xff");
}

#[cfg(unix)]
#[test]
fn find_follow_distinguishes_loops_and_broken_links() {
    use std::os::unix::fs::symlink;
    let w = Work::new();
    w.put("d/f", "");
    symlink("missing", w.0.join("d/broken")).unwrap();
    symlink("loop", w.0.join("d/loop")).unwrap();
    for (root, expected) in [("d", "d\nd/broken\nd/f\n"), ("d/loop", "")] {
        let out = w.run(&format!("find -L {root}"), 1);
        assert_eq!(out.stdout, expected.as_bytes());
        assert!(String::from_utf8_lossy(&out.stderr).contains("Too many levels of symbolic links"));
    }
    w.check("find d/loop -type l", 0, "d/loop\n");
}

#[cfg(unix)]
#[test]
fn sed_follow_symlinks_edits_target_and_backs_it_up() {
    use std::os::unix::fs::symlink;
    let w = Work::new();
    w.put("dir/target", "a\n");
    symlink("dir/target", w.0.join("link")).unwrap();
    symlink("link", w.0.join("chain")).unwrap();
    w.check("sed --follow-symlinks -i.bak 's/a/b/' chain", 0, "");
    assert!(w.0.join("chain").is_symlink() && w.0.join("link").is_symlink());
    w.check("cat dir/target dir/target.bak", 0, "b\na\n");
    w.check("sed -i 's/b/c/' link", 0, "");
    assert!(!w.0.join("link").is_symlink());
    w.check("cat dir/target link", 0, "b\nc\n");
}

#[cfg(unix)]
#[test]
fn diff_no_dereference_compares_link_text_recursively() {
    use std::os::unix::fs::symlink;
    let w = Work::new();
    w.put("l/f", "same");
    w.put("r/f", "same");
    symlink("f", w.0.join("l/s")).unwrap();
    symlink("./f", w.0.join("r/s")).unwrap();
    w.check("diff -rq l r", 0, "");
    symlink("missing", w.0.join("l/dangling")).unwrap();
    symlink("missing", w.0.join("r/dangling")).unwrap();
    w.check(
        "diff -rq --no-dereference l r",
        1,
        "Symbolic links l/s and r/s differ\n",
    );
    w.check(
        "diff --no-dereference l/s r/s",
        1,
        "Symbolic links l/s and r/s differ\n",
    );
    w.check(
        "diff --no-dereference l/s r/f",
        1,
        "File l/s is a symbolic link while file r/f is a regular file\n",
    );
    w.check(
        "diff --no-dereference -s l/dangling r/dangling",
        0,
        "Files l/dangling and r/dangling are identical\n",
    );
}
