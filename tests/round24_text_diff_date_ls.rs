//! Round 24 regressions, exercised in process and through child applets.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Work(PathBuf, bool);

fn both(test: impl Fn(&Work)) {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    for child in [false, true] {
        let dir = std::env::temp_dir().join(format!(
            "flash-r24-tddl-{}-{}",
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
        let binary = std::env::var_os("R24_FLASH_SH")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_flash-sh").into());
        let mut cmd = Command::new(binary);
        cmd.current_dir(&self.0)
            .args(["-c", script])
            .env("LC_ALL", "C")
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
fn seq_significant_digits() {
    both(|w| {
        w.check(
            "seq -f '%.17g' 9007199254740992 9007199254740994",
            0,
            "9007199254740992\n9007199254740993\n9007199254740994\n",
        );
        w.check(
            "seq -f '%.16E' 9007199254740993 9007199254740993",
            0,
            "9.0071992547409930E+15\n",
        );
        w.check("seq -f '%.20g' 0.1 0.1", 0, "0.1\n");
        w.check("seq -f '%.21g' 0.1 0.1", 0, "0.100000000000000000001\n");
    });
}

#[test]
fn formatted_groups() {
    both(|w| {
        w.check(
            "printf a >a; printf b >b; diff --changed-group-format='%<%>' a b",
            1,
            "a\nb\n",
        );
        w.check(
            "diff --line-format='%L' --changed-group-format='%<%>' a b",
            1,
            "ab",
        );
        w.check("diff --changed-group-format='%=' a b", 1, "a\n");
        w.check(
            "cp a b; diff --unchanged-group-format='%<%>' a b",
            0,
            "a\na\n",
        );
    });
}

#[test]
fn recursive_header_and_columns() {
    both(|w| {
        w.check(
            r"mkdir d e; printf 'a\n' >d/f; printf 'b\n' >e/f; diff -r --exclude=z d e",
            1,
            "diff -r '--exclude=z' d/f e/f\n1c1\n< a\n---\n> b\n",
        );
        w.check(
            r"printf 'a\rb\nab\bc\n' >a; printf 'z\nz\n' >b; diff -yt -W15 a b",
            1,
            "a\rb      | z\nab\x08c     | z\n",
        );
    });
}

#[test]
fn date_inputs_and_fields() {
    both(|w| {
        for (spec, expected) in [
            ("1200", "12:00:00\n"),
            ("745", "07:45:00\n"),
            ("2 hours hence", "02:00:00\n"),
            ("hour hence", "01:00:00\n"),
        ] {
            w.check(&format!("date -u -d '2024-05-01 {spec}' +%T"), 0, expected);
        }
        assert!(!w
            .run("date -u -d '2024-05-01 1260' +%T", 1)
            .stderr
            .is_empty());
        w.check(
            "date -u -d @0.12 '+%_6N|%-6N|%06N|%+5Y|%OF|%EY|%Od'",
            0,
            "12    |12|120000|+1970|%OF|1970|01\n",
        );
    });
}

#[test]
fn fractional_dst_transitions() {
    both(|w| {
        for (zone, epoch, expected) in [
            ("Australia/Lord_Howe", 0, "10:00:00 +1000 AEST\n"),
            ("Pacific/Chatham", 0, "12:45:00 +1245 +1245\n"),
            ("Australia/Lord_Howe", 1728142199, "01:59:59 +1030 +1030\n"),
            ("Australia/Lord_Howe", 1728142200, "02:30:00 +1100 +11\n"),
            ("Australia/Lord_Howe", 1712415600, "01:30:00 +1030 +1030\n"),
            ("Pacific/Chatham", 1727531999, "02:44:59 +1245 +1245\n"),
            ("Pacific/Chatham", 1727532000, "03:45:00 +1345 +1345\n"),
            ("Pacific/Chatham", 1712412000, "02:45:00 +1245 +1245\n"),
        ] {
            w.check(
                &format!("TZ={zone} date -d @{epoch} '+%T %z %Z'"),
                0,
                expected,
            );
        }
    });
}

#[test]
fn ls_c_locale() {
    both(|w| {
        w.check("touch f é; ls --quoting-style=clocale f", 0, "\"f\"\n");
        w.check("ls --quoting-style=c-maybe f", 0, "f\n");
        w.check("ls --quoting-style=c-maybe é", 0, "\"\\303\\251\"\n");
        w.check("ls --quoting-style=shell é", 0, "é\n");
    });
}
