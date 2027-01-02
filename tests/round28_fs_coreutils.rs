//! Round 28 coreutils regressions, both in-process and child applets.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, UNIX_EPOCH};

struct Work {
    dir: PathBuf,
    child: bool,
}

fn both(test: impl Fn(&Work)) {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    for child in [false, true] {
        let dir = std::env::temp_dir().join(format!(
            "flash-r28-fs-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        test(&Work { dir, child });
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Work {
    fn run(&self, script: &str, status: i32) -> Output {
        // Cross-compiled test binaries run with a different path in WSL.
        let binary = std::env::var_os("R28_FLASH_SH")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_flash-sh").into());
        let mut cmd = Command::new(binary);
        cmd.current_dir(&self.dir)
            .args(["-c", script])
            .env("LC_ALL", "C")
            .env("COLUMNS", "7")
            .env("MSYS2_ARG_CONV_EXCL", "")
            .env_remove("MSYS_NO_PATHCONV")
            .env_remove("POSIXLY_CORRECT")
            .env_remove("BASH_ENV")
            .env_remove("FLASH_SH_APPLET")
            .env_remove("FLASH_SH_ENCODED")
            .env_remove("FLASH_SH_NO_INPROC");
        if self.child {
            cmd.env("FLASH_SH_NO_INPROC", "1");
        }
        let out = cmd.output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(status),
            "child={} {script}: {out:?}",
            self.child
        );
        out
    }

    fn check(&self, script: &str, expected: &str) {
        let out = self.run(script, 0);
        assert!(out.stderr.is_empty(), "{script}: {out:?}");
        assert_eq!(out.stdout, expected.as_bytes(), "{script}: {out:?}");
    }

    fn fails(&self, script: &str, diagnostic: &str) {
        let out = self.run(script, 1);
        assert!(out.stdout.is_empty(), "{script}: {out:?}");
        assert_eq!(out.stderr, diagnostic.as_bytes(), "{script}: {out:?}");
    }

    fn put(&self, name: &str, data: &[u8]) {
        fs::write(self.dir.join(name), data).unwrap();
    }

    fn link(&self, source: &str, name: &str) {
        fs::hard_link(self.dir.join(source), self.dir.join(name)).unwrap();
    }

    fn dir_link(&self, name: &str) {
        fs::create_dir(self.dir.join("tree")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(self.dir.join("tree"), self.dir.join(name)).unwrap();
        #[cfg(windows)]
        {
            let out = Command::new("cmd.exe")
                .current_dir(&self.dir)
                .args(["/d", "/c", "mklink", "/J", &name.replace('/', "\\"), "tree"])
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        }
        assert!(self.dir.join(name).is_symlink());
    }
}

#[cfg(windows)]
#[test]
fn dos_alias_cannot_overwrite_staged_backup_or_rename_the_long_entry() {
    both(|w| {
        let long = "LongDestinationName.txt";
        let short = "LONGDE~1.TXT";
        w.put("a", b"SRC");
        w.put(long, b"ORIGINAL");
        // 8.3 aliases can be disabled independently on each volume.
        if !w.dir.join(short).exists() {
            return;
        }
        w.check("cp --remove-destination a LONGDE~1.TXT", "");
        assert_eq!(fs::read(w.dir.join(long)).unwrap(), b"SRC");
        fs::remove_file(w.dir.join(long)).unwrap();
        w.put(long, b"ORIGINAL");
        if !w.dir.join(short).exists() {
            return;
        }
        w.fails(
            "cp -b a LONGDE~1.TXT",
            "cp: cannot create regular file 'LONGDE~1.TXT': File exists\n",
        );
        assert_eq!(fs::read(w.dir.join("LONGDE~1.TXT~")).unwrap(), b"ORIGINAL");
        assert_eq!(fs::read(w.dir.join("a")).unwrap(), b"SRC");
        assert_eq!(fs::read_dir(&w.dir).unwrap().count(), 2);
    });
}

#[test]
fn directory_link_update_detects_its_own_referent() {
    both(|w| {
        w.dir_link("j");
        w.put("tree/a", b"T");
        w.check("touch -d @1700000300 tree; touch -h -d @1700000300 j", "");
        w.fails("cp -PuT j tree", "cp: 'j' and 'tree' are the same file\n");
        assert_eq!(fs::read(w.dir.join("tree/a")).unwrap(), b"T");
    });
}

#[cfg(unix)]
#[test]
fn symlink_copy_cannot_destroy_the_file_it_points_to() {
    both(|w| {
        w.put("a", b"SRC");
        std::os::unix::fs::symlink("a", w.dir.join("j")).unwrap();
        w.check("touch -d @100 a; touch -h -d @200 j", "");
        for flags in ["-P", "-Pu", "-a --remove-destination"] {
            w.fails(
                &format!("cp {flags} j a"),
                "cp: 'j' and 'a' are the same file\n",
            );
            assert!(!w.dir.join("a").is_symlink());
            assert_eq!(fs::read(w.dir.join("a")).unwrap(), b"SRC");
        }
    });
}

#[test]
fn update_uses_the_first_destination_for_the_source_hardlink_group() {
    both(|w| {
        w.put("a", b"SRC");
        w.link("a", "b");
        w.check("mkdir out; touch -d @200 a", "");
        for (order, expected) in [("a b", "NEW"), ("b a", "SRC")] {
            w.put("out/a", b"NEW");
            w.check("touch -d @300 out/a", "");
            w.check(
                &format!("cp -au {order} out; cat out/a out/b"),
                &expected.repeat(2),
            );
            w.put("out/b", b"edited");
            assert_eq!(fs::read(w.dir.join("out/a")).unwrap(), b"edited");
            assert_eq!(fs::read(w.dir.join("a")).unwrap(), b"SRC");
            w.check("rm out/a out/b", "");
        }
    });
}

#[test]
fn archive_dereference_preserves_identity_through_directory_aliases() {
    both(|w| {
        w.dir_link("j");
        w.put("tree/a", b"T");
        w.check("mkdir out; cp -aL j tree out", "");
        w.put("out/tree/a", b"edited");
        assert_eq!(fs::read(w.dir.join("out/j/a")).unwrap(), b"edited");
        assert_eq!(fs::read(w.dir.join("tree/a")).unwrap(), b"T");
    });
}

#[test]
fn copying_an_already_linked_file_is_a_noop() {
    both(|w| {
        w.put("a", b"SRC");
        w.link("a", "b");
        w.check("cp -l a b", "");
        w.put("b", b"edited");
        assert_eq!(fs::read(w.dir.join("a")).unwrap(), b"edited");
    });
}

#[cfg(unix)]
#[test]
fn direct_hard_links_follow_the_requested_dereference_policy() {
    use std::os::unix::fs::{symlink, MetadataExt};
    both(|w| {
        let stat = |name: &str| fs::symlink_metadata(w.dir.join(name)).unwrap();
        w.put("a", b"SRC");
        symlink("a", w.dir.join("j")).unwrap();
        for (flags, name) in [("-l", "one"), ("-Ll", "two"), ("-Hl", "three")] {
            w.check(&format!("cp {flags} j {name}"), "");
            assert!(stat(name).is_file());
            assert_eq!(stat(name).ino(), stat("a").ino());
        }
        for (flags, dest) in [("-aL", "logical"), ("-aH", "args")] {
            w.check(&format!("mkdir {dest}; cp {flags} a j {dest}"), "");
            let a = stat(&format!("{dest}/a"));
            assert!(a.is_file());
            assert_eq!(a.ino(), stat(&format!("{dest}/j")).ino());
            assert_ne!(a.ino(), stat("a").ino());
        }
        w.dir_link("dirlink");
        w.put("b", b"OLD");
        w.check("cp -Pl dirlink b", "");
        assert!(stat("b").is_symlink());
        assert_eq!(stat("dirlink").ino(), stat("b").ino());
        assert_eq!(stat("b").nlink(), 2);
    });
}

#[test]
fn parents_restore_mtime_only_for_new_directories() {
    both(|w| {
        let mtime = |name: &str| fs::metadata(w.dir.join(name)).unwrap().modified().unwrap();
        let old = UNIX_EPOCH + Duration::from_secs(1700000100);
        w.check("mkdir d out one; touch -d @1700000100 d/a d/b d", "");
        w.check("cp -a --parents d/a one", "");
        assert_eq!(mtime("one/d"), old);
        w.check("cp -a --parents d/a d/b out", "");
        assert_eq!(mtime("out/d/a"), old);
        assert_eq!(mtime("out/d/b"), old);
        assert!(mtime("out/d") > old);
    });
}

#[test]
fn overlong_suffix_does_not_truncate_an_existing_file() {
    both(|w| {
        w.put("i", b"x");
        w.put("p999", b"KEEP");
        for opts in ["-b1 ", ""] {
            w.fails(&format!("split {opts}--numeric-suffixes=999 i p"),
                "split: numerical suffix start value is too large for the suffix length\nTry 'split --help' for more information.\n");
            assert_eq!(fs::read(w.dir.join("p999")).unwrap(), b"KEEP");
        }
        w.check("split -a3 -b1 --numeric-suffixes=999 i p; cat p999", "x");
    });
}

#[test]
fn selected_chunks_use_platform_remainder_rules() {
    both(|w| {
        w.put("i", b"abc");
        w.put("lines", b"a\nb\nc");
        let linux = cfg!(target_os = "linux");
        w.check("split -n 1/2 i", if linux { "ab" } else { "a" });
        w.check("split -n 2/2 i", if linux { "c" } else { "bc" });
        w.check("split -n l/1/2 lines", if linux { "a\nb\n" } else { "a\n" });
        w.check("split -n l/2/2 lines", if linux { "c" } else { "b\nc" });
    });
}

#[test]
fn checksum_tag_spacing_and_nul_terminated_names() {
    both(|w| {
        w.put("a", b"abc");
        for (tool, tag, hex) in [
            ("md5sum", "MD5", "900150983cd24fb0d6963f7d28e17f72"),
            (
                "sha256sum",
                "SHA256",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
        ] {
            w.put("list", format!("{tag}  (a) = {hex}\n").as_bytes());
            w.fails(
                &format!("{tool} --strict -c list"),
                &format!("{tool}: list: no properly formatted checksum lines found\n"),
            );
            w.put("list", format!("{hex}  a\0").as_bytes());
            w.check(&format!("{tool} -c list"), "a: OK\n");
        }
    });
}

#[test]
fn high_precision_seq_steps_and_endpoint() {
    both(|w| {
        w.check(
            "seq -f %.20f 1.1 .1 1.3",
            "1.10000000000000000002\n1.20000000000000000004\n",
        );
        w.check(
            "seq -f '[%+024.20F]' 1.1 .1 1.3",
            "[+01.10000000000000000002]\n[+01.20000000000000000004]\n",
        );
        w.check(
            "seq -f %.20f 1e-21 1e-21 5e-21",
            &("0.00000000000000000000\n".repeat(4) + "0.00000000000000000001\n"),
        );
        w.check(
            "seq -f %.20f 1.3 -.1 1.1",
            "1.29999999999999999996\n1.19999999999999999993\n",
        );
        w.check(
            "seq -f %.20g 1.1 .1 1.30000000000000001",
            "1.1\n1.2\n1.3000000000000000001\n",
        );
        w.check(
            "seq -f %.20f 1.1 .1 1.30000000000000001",
            "1.10000000000000000002\n1.20000000000000000004\n1.30000000000000000007\n",
        );
    });
}

#[test]
fn side_by_side_diff_restores_right_column_after_carriage_return() {
    both(|w| {
        w.put("a", b"a\n");
        for data in [b"b\rc\n".as_slice(), b"xxxxx\rc\n"] {
            w.put("b", data);
            let out = w.run("diff -yt -W12 a b", 1);
            let right = if data[0] == b'b' { "b" } else { "xxxx" };
            assert_eq!(
                out.stdout,
                format!("a    |  {right}\r        c\n").as_bytes()
            );
            assert!(out.stderr.is_empty());
        }
    });
}

#[test]
fn inherited_columns_and_exact_fit() {
    both(|w| {
        w.check("touch a b c d", "");
        w.check("ls -C", "a  c\nb  d\n");
        w.check("ls --format=vertical", "a  c\nb  d\n");
        w.check("ls -x", "a  b\nc  d\n");
        w.check("ls -m", "a, b,\nc, d\n");
        w.check("touch e f g; ls -w10 -C", "a  c  e  g\nb  d  f\n");
        w.check("ls --width=10 --format=across", "a  b  c  d\ne  f  g\n");
    });
}

#[test]
fn long_listing_pads_link_counts() {
    both(|w| {
        w.put("a", b"");
        w.put("b", b"");
        for i in 0..10 {
            w.link("a", &format!("link{i}"));
        }
        w.check("touch -d @1700000000 a b", "");
        let out = w.run("ls -go --time-style=+%s a b", 0);
        let rows = std::str::from_utf8(&out.stdout)
            .unwrap()
            .lines()
            .map(|s| &s[10..])
            .collect::<Vec<_>>();
        assert_eq!(rows, [" 11 0 1700000000 a", "  1 0 1700000000 b"]);
    });
}

#[test]
fn failed_dereference_uses_unknown_metadata_fields() {
    both(|w| {
        fs::create_dir(w.dir.join("d")).unwrap();
        w.dir_link("d/missing");
        fs::remove_dir(w.dir.join("tree")).unwrap();
        for (args, expected) in [
            ("-1Ls", "total 0\n? missing\n"),
            ("-iL", "? missing\n"),
            (
                "-goL --time-style=+%s",
                "total 0\nl????????? ? ? ? missing\n",
            ),
        ] {
            let out = w.run(&format!("ls {args} d"), 1);
            assert_eq!(out.stdout, expected.as_bytes());
            assert_eq!(
                out.stderr,
                b"ls: cannot access 'd/missing': No such file or directory\n"
            );
        }
    });
}

#[cfg(unix)]
#[test]
fn quoting_plain_backslash_and_hidden_control() {
    both(|w| {
        w.put("f\\o", b"");
        w.check("ls --quoting-style=c-maybe", "f\\o\n");
        fs::remove_file(w.dir.join("f\\o")).unwrap();
        w.put("f\x01o", b"");
        w.check("ls --quoting-style=shell -q", "f?o\n");
    });
}

#[cfg(windows)]
#[test]
fn windows_ls_and_find_count_the_same_per_file_blocks() {
    both(|w| {
        w.put("a", b"A");
        w.put("b", b"B");
        let out = w.run("ls -1s", 0);
        let text = std::str::from_utf8(&out.stdout).unwrap();
        // The temporary volume can use a different allocation unit from NTFS.
        let kib: u64 = text
            .lines()
            .nth(1)
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert!(kib > 0);
        assert_eq!(text, format!("total {}\n{kib} a\n{kib} b\n", 2 * kib));
        w.check("find a -printf '%b %k %s'", &format!("{} {kib} 1", 2 * kib));
    });
}

#[test]
fn repeated_find_size_and_unknown_time_conversions() {
    both(|w| {
        w.put("a", b"abc");
        w.check(
            "find a -printf '%010s|%s'",
            if cfg!(windows) {
                "0000000003|3"
            } else {
                "         3|3"
            },
        );
        #[cfg(target_os = "linux")]
        w.check("find a -printf '%T?'", "%?");
        #[cfg(windows)]
        w.fails("find a -printf '%T?'", "find: memory exhausted\n");
    });
}

#[test]
fn xargs_template_overflows_argument_list() {
    both(|w| {
        w.put("i", b"aa\n");
        w.fails(
            "xargs -I{} -s9 echo '[{}]' < i",
            "xargs: argument list too long\n",
        );
        w.put("i", b"aa\0");
        w.fails(
            "xargs -0 -I{} -s9 echo '[{}]' < i",
            "xargs: argument list too long\n",
        );
    });
}

#[cfg(windows)]
#[test]
fn cygpath_checks_dotdot_and_splits_posix_components() {
    both(|w| {
        w.fails(
            "cygpath -m notpresent/../x",
            "cygpath: error converting \"notpresent/../x\" - No such file or directory\n",
        );
        w.check("mkdir sub; cygpath -m sub/../x", "x\n");
        w.check("cygpath -mp /c/a::/d/b", "C:/a;.;D:/b\n");
        w.check("cygpath -mp :/c/a:", ".;C:/a;.\n");
        w.check("cygpath -mp a:/c/dir:/d/test", "a;C:/dir;D:/test\n");
    });
}

#[cfg(windows)]
#[test]
fn native_argument_converts_a_relative_tail_of_a_posix_list() {
    both(|w| {
        w.put("show.cmd", b"@echo %~1\r\n");
        w.check("./show.cmd '/c/q:/d/r:rel'", "C:\\q;D:\\r;rel\r\n");
        w.check("./show.cmd '/c/q:/d/r:rel/sub'", "C:\\q;D:\\r;rel\\sub\r\n");
        w.check("./show.cmd '/c/q:D:/r'", "/c/q:D:/r\r\n");
    });
}

#[test]
fn split_filter_and_tee_nopipe_survive_closed_pipes() {
    both(|w| {
        let out = w.run("printf '%200000s' x | split --filter='exit 7'", 7);
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("FILE=xaa"),
            "child={} {out:?}",
            w.child
        );
        w.check(
            "printf 'line1\\n%200000s\\n' x | split --filter='head -n 1'",
            "line1\n",
        );
        w.check(
            "printf 'a\\n' | split --filter='set -o pipefail; yes | head -n 1 >/dev/null; echo \"${PIPESTATUS[*]}\"'",
            "141 0\n",
        );
        w.check(
            "printf '%200000s\\n' x | tee -p tee_p.out | head -n 0; echo \"${PIPESTATUS[*]}:$(wc -c < tee_p.out)\"",
            "0 0 0:200001\n",
        );
        let warn = w.run(
            "printf '%200000s\\n' x | tee --output-error=warn tee_w.out | head -n 0; echo \"${PIPESTATUS[*]}:$(wc -c < tee_w.out)\"",
            0,
        );
        assert_eq!(warn.stdout, b"0 1 0:200001\n", "child={} {warn:?}", w.child);
        assert!(
            String::from_utf8_lossy(&warn.stderr).contains("tee: standard output:"),
            "child={} {warn:?}",
            w.child
        );
    });
}
