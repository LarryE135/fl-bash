//! Round 21 regressions, exercised in process and through child applets.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Work(PathBuf, bool);

fn both(test: impl Fn(&Work)) {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    for child in [false, true] {
        let dir = std::env::temp_dir().join(format!(
            "flash-r21-applets-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        test(&Work(dir, child));
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Work {
    fn run(&self, script: &str, status: i32) -> Output {
        // The Windows host's compile-time binary path is unavailable in WSL.
        let binary = std::env::var_os("R21_FLASH_SH")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_flash-sh").into());
        let mut cmd = Command::new(binary);
        cmd.current_dir(&self.0)
            .args(["-c", script])
            .env("LC_ALL", "C.UTF-8")
            .env_remove("BASH_ENV")
            .env_remove("FLASH_SH_APPLET")
            .env_remove("FLASH_SH_ENCODED")
            .env_remove("FLASH_SH_NO_INPROC");
        if self.1 {
            cmd.env("FLASH_SH_NO_INPROC", "1");
        }
        let out = cmd.output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(status),
            "child={} {script}: {out:?}",
            self.1
        );
        out
    }

    fn check(&self, script: &str, status: i32, expected: &str) {
        let out = self.run(script, status);
        assert!(out.stderr.is_empty(), "{script}: {out:?}");
        assert_eq!(out.stdout, expected.as_bytes(), "{script}: {out:?}");
    }
}

#[test]
fn sort_swiss_dot_decimal_does_not_group_commas() {
    both(|w| {
        for locale in ["de_CH", "it_CH", "de_LI", "it_LI", "en_US", "es_MX"] {
            let grouped = matches!(locale, "en_US" | "es_MX");
            w.check(
                &format!(r"printf '1,5\n1,25\n2,0\n10,0\n' | LC_ALL={locale}.utf8 sort -n"),
                0,
                if grouped {
                    "1,5\n2,0\n10,0\n1,25\n"
                } else {
                    "1,25\n1,5\n2,0\n10,0\n"
                },
            );
            w.check(
                &format!(r"printf '1,5K\n1,25K\n2,0K\n' | LC_ALL={locale}.utf8 sort -h"),
                0,
                if grouped {
                    "1,5K\n2,0K\n1,25K\n"
                } else {
                    "1,25K\n1,5K\n2,0K\n"
                },
            );
        }
    });
}

#[test]
fn split_hex_suffix_width_counts_significant_digits() {
    both(|w| {
        for (prefix, options, first, second) in [
            ("sp", "--hex-suffixes=007", "07", "08"),
            ("wide", "--hex-suffixes=100", "100", "101"),
            ("fixed", "-a 3 --hex-suffixes=007", "007", "008"),
            ("zero", "--hex-suffixes=0000", "00", "01"),
            ("hex", "--hex-suffixes=000f", "0f", "10"),
            ("dec", "--numeric-suffixes=007", "07", "08"),
        ] {
            w.check(
                &format!(r"printf '1\n2\n' | split -l 1 {options} - {prefix}_"),
                0,
                "",
            );
            for (suffix, contents) in [(first, "1\n"), (second, "2\n")] {
                let path = w.0.join(format!("{prefix}_{suffix}"));
                assert_eq!(fs::read(path).unwrap(), contents.as_bytes());
            }
        }
    });
}

#[cfg(unix)]
#[test]
fn find_newer_uses_dangling_link_timestamp_but_rejects_loops() {
    use std::os::unix::fs::symlink;
    use std::time::{Duration, UNIX_EPOCH};
    both(|w| {
        symlink("missing", w.0.join("dang")).unwrap();
        symlink("loop", w.0.join("loop")).unwrap();
        let stamp = fs::symlink_metadata(w.0.join("dang"))
            .unwrap()
            .modified()
            .unwrap();
        for (file, time) in [
            ("old", UNIX_EPOCH),
            ("new", stamp + Duration::from_secs(60)),
        ] {
            fs::File::create(w.0.join(file))
                .unwrap()
                .set_modified(time)
                .unwrap();
        }
        for mode in ["-H", "-L", "-P"] {
            for flag in ["-newer", "-newermm"] {
                w.check(&format!("find {mode} old new {flag} dang"), 0, "new\n");
            }
        }
        for name in ["missing", "loop"] {
            let out = w.run(&format!("find -L new -newer {name}"), 1);
            assert!(out.stdout.is_empty() && String::from_utf8_lossy(&out.stderr).contains(name));
        }
    });
}

#[test]
fn diff_group_true_branch_keeps_closing_parentheses() {
    both(|w| {
        fs::write(w.0.join("f1"), b"a\nb\n").unwrap();
        fs::write(w.0.join("f2"), b"a\nX\n").unwrap();
        for (format, expected) in [
            ("[%(f=2?%(l=2?(yes):no):bad)]", "[(yes)]"),
            ("[%(f=2?%(l=1?(yes):no):bad)]", "[no]"),
            ("[%(f=1?%(l=2?(yes):no):bad)]", "[bad]"),
        ] {
            w.check(
                &format!(
                    "diff --changed-group-format='{format}' --unchanged-group-format='' f1 f2"
                ),
                1,
                expected,
            );
        }
    });
}

#[cfg(unix)]
#[test]
fn diff_recursive_headers_escape_utf8_and_raw_bytes_as_octal() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    both(|w| {
        for dir in ["a", "b"] {
            fs::create_dir(w.0.join(dir)).unwrap();
        }
        for (name, quoted) in [
            ("f_\u{10ff7f}.txt".as_bytes(), r"f_\364\217\275\277.txt"),
            (
                "\u{10ff80}\u{10ffff}".as_bytes(),
                r"\364\217\276\200\364\217\277\277",
            ),
            (b"r_\x80\xff".as_slice(), r"r_\200\377"),
        ] {
            let name = OsStr::from_bytes(name);
            for dir in ["a", "b"] {
                fs::write(w.0.join(dir).join(name), format!("{dir}\n")).unwrap();
            }
            w.check(
                "diff -r a b",
                1,
                &format!("diff -r \"a/{quoted}\" \"b/{quoted}\"\n1c1\n< a\n---\n> b\n"),
            );
            for dir in ["a", "b"] {
                fs::remove_file(w.0.join(dir).join(name)).unwrap();
            }
        }
    });
}

#[cfg(unix)]
#[test]
fn env_lists_signals_only_when_running_a_command() {
    both(|w| {
        let cmd = "env --ignore-signal=PIPE --list-signal-handling";
        w.check(&format!("{cmd} >/dev/null"), 0, "");
        w.check(&format!("{cmd} -i X=1"), 0, "X=1\n");
        let out = w.run(&format!("{cmd} true"), 0);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.stdout.is_empty() && err.contains("PIPE       (13): IGNORE"),
            "{out:?}"
        );
    });
}

#[test]
fn ls_time_style_uses_last_style_and_preserves_locked_exit2() {
    both(|w| {
        fs::create_dir(w.0.join("d")).unwrap();
        fs::write(w.0.join("d/a"), b"").unwrap();
        for opts in [
            "--time-style=bogus",
            "--time-style bogus",
            "-l --time-style=bad -C",
            "-l --time-style=bogus",
            "--time-style bogus -l",
            "--full-time --time-style=bad",
            "--time-style=bad -n",
            "--color=bad",
            "--time=unknown",
            "--quoting-style=bad",
            "--classify=bad",
            "--indicator-style=bad",
        ] {
            let out = w.run(&format!("ls {opts} d"), 2);
            assert!(
                out.stdout.is_empty() && !out.stderr.is_empty(),
                "{opts}: {out:?}"
            );
        }
        let out = w.run("ls -l --time-style=bad --time-style=+STAMP d/a", 0);
        assert!(
            out.stderr.is_empty() && out.stdout.ends_with(b"STAMP d/a\n"),
            "{out:?}"
        );
        let out = w.run("ls --time-style=bad --full-time d/a", 0);
        assert!(
            out.stderr.is_empty() && out.stdout.ends_with(b" d/a\n"),
            "{out:?}"
        );
        assert!(!w.run("ls --time-style", 2).stderr.is_empty());
    });
}
