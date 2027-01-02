//! Round 26 coreutils regressions, in-process and through child applets.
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
            "flash-r26-fs-{}-{}",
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
        // A cross-compiled WSL test cannot use the host's compile-time path.
        let binary = std::env::var_os("R26_FLASH_SH")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_flash-sh").into());
        let mut cmd = Command::new(binary);
        cmd.current_dir(&self.dir)
            .args(["-c", script])
            .env("LC_ALL", "C")
            .env("TZ", "UTC0")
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

    fn check(&self, script: &str, status: i32, expected: &str) {
        let out = self.run(script, status);
        assert!(out.stderr.is_empty(), "{script}: {out:?}");
        assert_eq!(out.stdout, expected.as_bytes(), "{script}: {out:?}");
    }

    fn directory_link(&self) {
        fs::create_dir(self.dir.join("tree")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("tree", self.dir.join("j")).unwrap();
        #[cfg(windows)]
        {
            let result = Command::new("cmd.exe")
                .current_dir(&self.dir)
                .args(["/d", "/c", "mklink", "/J", "j", "tree"])
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
        }
        assert!(self.dir.join("j").is_symlink());
    }

    fn mtime(&self, name: &str) -> u64 {
        fs::symlink_metadata(self.dir.join(name))
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }
}

#[test]
fn update_compares_link_itself_before_any_replacement() {
    both(|w| {
        w.directory_link();
        w.check(
            "printf keep >b; touch -d @300 tree; touch -h -d @100 j; touch -d @200 b",
            0,
            "",
        );
        for opts in ["-Pu", "--no-dereference --update=older", "-Puib", "-au"] {
            w.check(&format!("cp -v {opts} j b"), 0, "");
            assert_eq!(fs::read(w.dir.join("b")).unwrap(), b"keep");
            assert_eq!(w.mtime("b"), 200);
            assert!(!w.dir.join("b~").exists());
        }
        w.check("cp -P j k; touch -h -d @201 k; cp -TPuv j k", 0, "");
        assert_eq!(w.mtime("k"), 201);
        fs::remove_dir(w.dir.join("tree")).unwrap();
        w.check("cp -Pu j b; touch -h -d @200 j; cp -Pu j b", 0, "");
        assert_eq!(fs::read(w.dir.join("b")).unwrap(), b"keep");
        w.check("touch -h -d @301 j; cp -Pu j b", 0, "");
        assert!(w.dir.join("b").is_symlink());
    });
}

#[test]
fn archive_preserves_link_times_without_touching_referent() {
    both(|w| {
        w.directory_link();
        w.check("touch -d @300 tree; touch -h -d @100 j; cp -a j k", 0, "");
        let meta = fs::symlink_metadata(w.dir.join("k")).unwrap();
        assert!(meta.is_symlink());
        assert_eq!(
            meta.modified().unwrap(),
            UNIX_EPOCH + Duration::from_secs(100)
        );
        #[cfg(unix)]
        assert_eq!(
            meta.accessed().unwrap(),
            UNIX_EPOCH + Duration::from_secs(100)
        );
        assert_eq!(w.mtime("tree"), 300);
        #[cfg(windows)]
        {
            w.check("cp -Pl j dirlink && test -d dirlink", 0, "");
            assert!(w.dir.join("dirlink").is_symlink());
        }
        fs::remove_dir(w.dir.join("tree")).unwrap();
        w.check("cp -a j missing", 0, "");
        assert_eq!(w.mtime("missing"), 100);
    });
}

#[cfg(unix)]
#[test]
fn hard_link_and_archive_preserve_symlink_identity() {
    use std::os::unix::fs::MetadataExt;
    both(|w| {
        std::os::unix::fs::symlink("missing", w.dir.join("a")).unwrap();
        w.check("cp -Pl a b; mkdir out; cp -a a b out", 0, "");
        let stat = |path: &str| fs::symlink_metadata(w.dir.join(path)).unwrap();
        assert_eq!(stat("a").ino(), stat("b").ino());
        assert_eq!(stat("a").nlink(), 2);
        assert_ne!(stat("a").ino(), stat("out/a").ino());
        assert_eq!(stat("out/a").ino(), stat("out/b").ino());
        assert_eq!(stat("out/a").nlink(), 2);
        assert!(stat("out/a").is_symlink());
    });
}

#[test]
fn backup_moves_dangling_link_and_plain_copy_refuses_it() {
    both(|w| {
        w.directory_link();
        fs::remove_dir(w.dir.join("tree")).unwrap();
        w.run("printf x >a; cp a j", 1);
        let target = fs::read_link(w.dir.join("j")).unwrap();
        for flag in ["-b", "--backup"] {
            w.check(&format!("cp {flag} a j; cat j"), 0, "x");
            assert_eq!(fs::read_link(w.dir.join("j~")).unwrap(), target);
            assert!(!w.dir.join("tree").exists());
            fs::remove_file(w.dir.join("j")).unwrap();
            fs::rename(w.dir.join("j~"), w.dir.join("j")).unwrap();
        }
    });
}

#[test]
fn name_only_ls_skips_child_dereference_but_checks_operands() {
    both(|w| {
        w.directory_link();
        fs::remove_dir(w.dir.join("tree")).unwrap();
        w.check("ls -1L .", 0, "j\n");
        assert!(!w.run("ls -L j", 2).stderr.is_empty());
        let long = w.run("ls -lL .", 1);
        assert!(!long.stderr.is_empty());
        assert!(String::from_utf8_lossy(&long.stdout).contains("l?????????"));
    });
}

#[test]
fn ls_format_names_prefixes_and_precedence() {
    both(|w| {
        w.check("touch a b c d", 0, "");
        for (format, layout) in [
            ("single-column", "a\nb\nc\nd\n"),
            ("s", "a\nb\nc\nd\n"),
            ("vertical", "a  c\nb  d\n"),
            ("vert", "a  c\nb  d\n"),
            ("across", "a  b\nc  d\n"),
            ("horizontal", "a  b\nc  d\n"),
            ("h", "a  b\nc  d\n"),
            ("commas", "a, b,\nc, d\n"),
        ] {
            w.check(&format!("ls -l -w7 --format={format}"), 0, layout);
        }
        for format in ["l", "long", "verbose", "verb"] {
            let out = w.run(&format!("ls --format {format} a"), 0);
            assert_eq!(out.stdout, w.run("ls -l a", 0).stdout);
        }
        for bad in ["v", "ve", "ver", "other"] {
            assert!(!w.run(&format!("ls --format={bad}"), 2).stderr.is_empty());
        }
    });
}

#[test]
fn ls_control_toggles_are_independent_of_quoting() {
    both(|w| {
        w.check(
            "touch é; ls -q é; ls --hide-control-chars -N é",
            0,
            "??\n??\n",
        );
        w.check("ls -q --show-control-chars é", 0, "é\n");
        w.check("ls -qb é; ls -Qq é", 0, "\\303\\251\n\"\\303\\251\"\n");
        w.check("LC_ALL=C.UTF-8 ls -q é", 0, "é\n");
        #[cfg(unix)]
        {
            w.check(
                r"touch $'a\tb' $'c\nd' $'x\xff'; ls -1q",
                0,
                "a?b\nc?d\nx?\n??\n",
            );
            w.check(
                r"ls --hide-control-chars --quoting-style=shell $'a\tb'",
                0,
                "'a?b'\n",
            );
            w.check(r"ls -q --show-control-chars $'c\nd'", 0, "c\nd\n");
            w.check(r"ls -bq $'a\tb'; ls -qQ $'c\nd'", 0, "a\\tb\n\"c\\nd\"\n");
        }
    });
}

#[test]
fn ls_width_sort_and_dynamic_size_columns() {
    both(|w| {
        w.check("touch aa z b; ls -1 --sort=width", 0, "b\nz\naa\n");
        w.check("ls -1r --sort=width aa z b", 0, "aa\nz\nb\n");
        w.check(
            "touch é; ls -b --sort=width é aa z",
            0,
            "z\naa\n\\303\\251\n",
        );
        w.check(
            "touch -d @100 aa; printf 1234567890 >b; touch -d @100 b",
            0,
            "",
        );
        let check_fields = |cmd: &str, fields: &[&str]| {
            let out = w.run(cmd, 0);
            let lines = std::str::from_utf8(&out.stdout).unwrap();
            let values: Vec<_> = lines.lines().map(|line| &line[10..]).collect();
            assert_eq!(values, fields, "{cmd}");
        };
        check_fields("ls -go --time-style=+%s aa", &[" 1 0 100 aa"]);
        check_fields(
            "ls -go --time-style=+%s aa b",
            &[" 1  0 100 aa", " 1 10 100 b"],
        );
        check_fields(
            "ls -go --time-style=+%s --block-size=2 aa b",
            &[" 1 0 100 aa", " 1 5 100 b"],
        );
        w.check("mkdir d; mv aa b d", 0, "");
        let out = w.run("ls -go --time-style=+%s d", 0);
        let listing = String::from_utf8(out.stdout).unwrap();
        assert!(listing.contains(" 1  0 100 aa\n"));
        assert!(listing.ends_with(" 1 10 100 b\n"));
    });
}

#[test]
fn checksums_accept_tabs_and_compact_tags_but_reject_junk() {
    both(|w| {
        fs::write(w.dir.join("a"), b"abc").unwrap();
        fs::write(w.dir.join("a) = b"), b"abc").unwrap();
        for (tool, tag, hex) in [
            ("md5sum", "MD5", "900150983cd24fb0d6963f7d28e17f72"),
            (
                "sha256sum",
                "SHA256",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
        ] {
            let list = format!("{hex}\ta\n{tag}(a)={hex}\n{tag} (a) =\t{hex}\n{tag}\t(a) = {hex}\n{tag}(a) = b)\t= {hex}\n");
            fs::write(w.dir.join("list"), list).unwrap();
            w.check(
                &format!("{tool} -c --strict <list"),
                0,
                "a: OK\na: OK\na: OK\na: OK\na) = b: OK\n",
            );
            fs::write(w.dir.join("list"), format!("{hex}\t*a\n{hex}\t a\n")).unwrap();
            w.check(&format!("{tool} -c --strict list"), 0, "a: OK\na: OK\n");
            fs::write(
                w.dir.join("list"),
                format!("{tag}(a)={hex}x\n{tag}(a)=={hex}\n{hex} a\n"),
            )
            .unwrap();
            let bad = w.run(&format!("{tool} -c --strict list"), 1);
            assert_eq!(bad.stdout, b"a: OK\n");
            assert!(!bad.stderr.is_empty());
        }
    });
}

#[test]
fn split_explicit_suffix_exhaustion_and_length() {
    both(|w| {
        fs::write(w.dir.join("i"), b"ab").unwrap();
        for (flags, prefix, expected) in [
            ("--numeric-suffixes=99", "p", "p99"),
            ("--hex-suffixes=ff", "h", "hff"),
            ("-a0 --numeric-suffixes=99", "q", "q99"),
            ("-a1 --numeric-suffixes=9", "r", "r9"),
        ] {
            let out = w.run(&format!("split -n 2 {flags} i {prefix}"), 1);
            assert_eq!(out.stderr, b"split: output file suffixes exhausted\n");
            assert_eq!(fs::read(w.dir.join(expected)).unwrap(), b"a");
            w.check(&format!("ls -1 {prefix}*"), 0, &format!("{expected}\n"));
        }
        w.check(
            "split -n 2 -a3 --numeric-suffixes=99 i s; cat s099 s100",
            0,
            "ab",
        );
        w.check(
            "split -n 2 -a3 --hex-suffixes=ff i t; cat t0ff t100",
            0,
            "ab",
        );
        w.check("split -e -n 101 -d i u; cat u000 u001", 0, "ab");
        w.run("split -n 11 -d -a1 i v", 1);
        assert!(!w.dir.join("v0").exists());
        let out = w.run("split -n r/3 --numeric-suffixes=98 i w", 1);
        assert_eq!(out.stderr, b"split: output file suffixes exhausted\n");
        assert!(!w.dir.join("w98").exists());
        let out = w.run("split -n 3 --numeric-suffixes=998 i y", 1);
        assert!(String::from_utf8_lossy(&out.stderr).contains("too large"));
        assert!(!w.dir.join("y998").exists());
    });
}

#[test]
fn seq_uses_rounded_product_and_sum_for_scientific_and_general() {
    both(|w| {
        w.check("seq -f %.20g 1.1 .1 1.3", 0, "1.1\n1.2\n");
        w.check("seq -f %.19g 1.1 .1 1.3", 0, "1.1\n1.2\n1.3\n");
        w.check(
            "seq -f %.20e 1.1 .1 1.3",
            0,
            "1.10000000000000000002e+00\n1.20000000000000000004e+00\n",
        );
        w.check(
            "seq -s, -f '[%.20G]' 1.1 .1 1.4",
            0,
            "[1.1],[1.2],[1.3000000000000000001]\n",
        );
        w.check(
            "seq -f %.20g 1.3 -.1 1.1",
            0,
            "1.3\n1.1999999999999999999\n",
        );
        w.check(
            "seq -f %.20e 9.99 .01 10.02",
            0,
            concat!(
                "9.98999999999999999979e+00\n1.00000000000000000000e+01\n",
                "1.00100000000000000002e+01\n1.00199999999999999995e+01\n",
            ),
        );
        w.check("seq -f %.20E 0 .1 .3", 0,
            "0.00000000000000000000E+00\n1.00000000000000000001E-01\n2.00000000000000000003E-01\n3.00000000000000000011E-01\n");
    });
}

#[test]
fn diff_forward_ed_hunks_use_original_line_numbers() {
    both(|w| {
        w.check(
            r"printf 'x\n' >a; printf 'y\n' >b; diff -f a b",
            1,
            "c1\ny\n.\n",
        );
        fs::write(w.dir.join("a"), b"1\n2\n3\n4\n5\n6\n7\n8\n9\n").unwrap();
        fs::write(w.dir.join("b"), b"0\n1\nx\n.\n4\n7\n9\ny\n").unwrap();
        for opt in ["-f", "--forward-ed", "-af"] {
            w.check(
                &format!("diff {opt} a b"),
                1,
                "a0\n0\n.\nc2 3\nx\n.\n.\nd5 6\nd8\na9\ny\n.\n",
            );
        }
        w.check("diff -f a a", 0, "");
        w.run("diff -ef a b", 2);
        w.check(
            r"printf 'x\n' >a; printf 'x\ty\n' >b; diff -tf a b",
            1,
            "c1\nx       y\n.\n",
        );
        let bad = w.run("printf x >a; printf y >b; diff -f a b", 2);
        assert_eq!(bad.stdout, b"c1\ny\n.\n");
        assert!(String::from_utf8_lossy(&bad.stderr).contains("No newline at end of file"));
    });
}
