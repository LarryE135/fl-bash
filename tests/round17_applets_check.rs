//! Round 17 built-in jq, text, filesystem and read-only checker regressions.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

struct Work(PathBuf);

impl Work {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "flash-r17-applets-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
        cmd.current_dir(&self.0)
            .env("LC_ALL", "C")
            .env("FLASH_SH_JQ", "builtin")
            .env_remove("BASH_ENV")
            .env_remove("FLASH_SH_APPLET")
            .env_remove("FLASH_SH_NO_INPROC");
        cmd
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[track_caller]
fn run(script: &str, code: i32) -> Output {
    let dir = Work::new();
    let out = dir.command().args(["-c", script]).output().unwrap();
    assert_eq!(out.status.code(), Some(code), "{script}: {out:?}");
    out
}

#[track_caller]
fn check(script: &str, expected: &str) {
    let out = run(script, 0);
    assert!(out.stderr.is_empty(), "{script}: {out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{script}");
}

#[test]
fn foreach_empty_update_resets_only_the_carried_value() {
    check(
        r#"jq -nc 'foreach (1,2,3) as $x (100; if $x==2 then empty else . + $x end; .)'
jq -nc 'foreach (1,2,3) as $x (0; if $x==2 then empty else . + $x end)'
jq -nc 'foreach (1,2,3) as $x (100; if $x==1 then empty else . + $x end; .)'
jq -nc 'foreach (1,2,3) as $x (100; if $x==2 then empty else . + $x, . + 10 end; .)'"#,
        "101\n3\n1\n3\n2\n5\n101\n110\n3\n10\n",
    );
    let out = run(
        r#"jq -nc 'foreach (1,2,3) as $x (100; if $x==2 then empty else . + $x, . - $x end; .)'"#,
        5,
    );
    assert_eq!(out.stdout, b"101\n99\n3\n");
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot be subtracted"));
}

#[test]
fn break_propagates_through_try_per_locked_compat() {
    // Locked by tests/compat_regressions.rs:8045: label/break exits through try/catch.
    check(
        r#"jq -nc '[label $out | range(5) | try (if . == 2 then break $out else . end) catch "caught"]'
jq -nc '[limit(1; try (1,2) catch "wrong")]'
jq -nc 'first(try (1,2) catch "wrong")'
jq -nc '[limit(2; (range(10))?)]'"#,
        "[0,1]\n[1]\n1\n[0,1]\n",
    );
}

#[test]
fn format_strings_apply_to_interpolations_only() {
    check(
        r#"jq -nc '{"a":"a b"} | @uri "https://x/ p q \(.a)"'
jq -nc '{"s":"a b"} | @sh "echo \(.s)"'
jq -nr '"<a>" | @html "<b>\(.)</b>"'
jq -nr '"x" | @json "json=\(.)"'
jq -nr 'true | @text "text=\(.)"'
jq -nr '[1,"x"] | @csv "csv=\(.)"'
jq -nr '[1,"x"] | @tsv "tsv=\(.)"'
jq -nr '"hi" | @base64 "b64=\(.)"'
jq -nr '"eA==" | @base64d "decoded=\(.)"'
jq -nr '@uri "plain text"'
jq -nr '@uri "\("x y","z")/\(1,2)"'
jq -nc '[limit(1; @text "\(1,error("late"))") ]'"#,
        concat!(
            "\"https://x/ p q a%20b\"\n\"echo 'a b'\"\n<b>&lt;a&gt;</b>\n",
            "json=\"x\"\ntext=true\ncsv=1,\"x\"\ntsv=1\tx\nb64=aGk=\ndecoded=x\n",
            "plain text\nx%20y/1\nx%20y/2\nz/1\nz/2\n[\"1\"]\n"
        ),
    );
}

#[test]
fn join_two_collects_pairs_and_reports_arity() {
    check(r#"printf '[{"id":"a"},{"id":"b"}]' | jq -c 'JOIN({"a":{"v":10}}; .id)'
jq -nc 'builtins | map(select(startswith("JOIN/")))'
jq -nc '[] | JOIN({}; .)'
jq -nc '["a","b"] | JOIN({"a":1}; .[]; .)'"#,
        "[[{\"id\":\"a\"},{\"v\":10}],[{\"id\":\"b\"},null]]\n[\"JOIN/2\",\"JOIN/3\",\"JOIN/4\"]\n[]\n[\"a\",1]\n[\"b\",null]\n");
    let out = run(r#"jq -nc '[{}] | JOIN({}; .)'"#, 5);
    assert!(String::from_utf8_lossy(&out.stderr).contains("Cannot index object with object"));
}

#[test]
fn jq_negative_filters_are_operands() {
    check(
        r#"jq -nc '-1'
printf '{"a":1}\n' | jq -c '-.a'
jq -nc '-5 % 2'
jq -nc '-(1+2)'
jq -nc --argjson x 7 '-$x'
echo "$(printf '{"a":2}' | jq -c '-.a')""#,
        "-1\n-1\n-1\n-3\n-7\n-2\n",
    );
    run("jq -nc -Z", 2);
}

#[test]
fn version_keys_normalize_before_comparison_and_deduplication() {
    check(
        r#"printf 'A1\na1\nFOO\nfoo\n' | sort -V -f
printf 'a1\nA1\nFOO\nfoo\n' | sort -Vfu
printf 'x-10\nx2\nx-2\n' | sort -Vdu
printf 'x\00110\nx2\nx\0012\n' | sort -Viu
printf 'a10:2\nA2:1\nA10:1\n' | sort -t: -k1,1Vf -k2,2n
printf 'a2\nA10\n' | sort -cVf"#,
        "A1\na1\nFOO\nfoo\na1\nFOO\nx2\nx-10\nx2\nx\u{1}10\nA2:1\nA10:1\na10:2\n",
    );
}

#[test]
fn empty_expand_lists_default_to_eight_but_zero_is_invalid() {
    for opt in ["-t ''", "--tabs=", "-t ' '", "-t ','"] {
        check(&format!(r"printf '\tx\n' | expand {opt}"), "        x\n");
    }
    for opt in ["-t 0", "-t 0,4"] {
        let out = run(&format!(r"printf '\tx\n' | expand {opt}"), 1);
        assert!(out.stdout.is_empty());
        assert_eq!(out.stderr, b"expand: tab size cannot be 0\n");
    }
}

#[test]
fn tac_empty_separator_depends_on_regex_mode() {
    let out = run(r"printf 'a\nb\n' | tac -r -s ''", 1);
    assert!(out.stdout.is_empty());
    assert_eq!(out.stderr, b"tac: separator cannot be empty\n");
    check(r"printf 'a\0b\0' | tac -s ''", "b\0a\0");
}

#[test]
fn tac_rewinds_files_but_not_pipes() {
    check(
        r"printf 'a\nb\n' >f; tac - - <f; cat f | tac - -; tac -r - - <f",
        &"b\na\n".repeat(5),
    );
}

#[test]
fn tail_reports_appearance_and_atomic_replacement() {
    let dir = Work::new();
    let stdout = dir.0.join("out");
    let stderr = dir.0.join("err");
    let log = dir.0.join("log");
    let mut child = dir
        .command()
        .env("FLASH_SH_APPLET", "1")
        .args(["tail", "-F", "-s", "0.02", "log"])
        .stdout(fs::File::create(&stdout).unwrap())
        .stderr(fs::File::create(&stderr).unwrap())
        .spawn()
        .unwrap();
    let wait_for = |path: &PathBuf, needle: &str| {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            if fs::read_to_string(path)
                .unwrap_or_default()
                .contains(needle)
            {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    };
    let started = wait_for(&stderr, "cannot open");
    let appeared = started && fs::write(&log, "first\n").is_ok() && wait_for(&stdout, "first\n");
    let new = dir.0.join("new");
    let replaced = appeared
        && fs::write(&new, "second\n").is_ok()
        && fs::rename(new, &log).is_ok()
        && wait_for(&stdout, "second\n");
    let _ = child.kill();
    child.wait().unwrap();
    let err = fs::read_to_string(stderr).unwrap();
    assert!(
        replaced,
        "started={started}, appeared={appeared}, stderr={err}"
    );
    assert_eq!(fs::read(stdout).unwrap(), b"first\nsecond\n");
    assert!(
        err.ends_with(concat!(
            "tail: 'log' has appeared;  following new file\n",
            "tail: 'log' has been replaced;  following new file\n"
        )),
        "{err}"
    );
}

#[cfg(windows)]
#[test]
fn case_only_moves_preserve_locked_overwrite_policy_and_hard_links() {
    // Locked by tests/windows/round8_fs.py:107: regular-file case-only mv obeys -n / -i.
    for (flag, expected_rc) in [("-n", 0), ("-i", 1), ("--update=none-fail", 1)] {
        let dir = Work::new();
        let source = dir.0.join("foo");
        let peer = dir.0.join("peer");
        fs::write(&source, "A").unwrap();
        fs::hard_link(&source, &peer).unwrap();
        let out = dir
            .command()
            .args(["-c", &format!("mv {flag} foo FOO </dev/null")])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(expected_rc), "{flag}: {out:?}");
        assert!(fs::read_dir(&dir.0)
            .unwrap()
            .any(|f| f.unwrap().file_name() == "foo"));
        assert_eq!(fs::read(peer).unwrap(), b"A");
    }
}

#[test]
fn ls_ignore_wildcards_protect_leading_periods() {
    for pattern in ["?hidden", "*hidden", "[.]hidden"] {
        check(
            &format!("touch .hidden .b~ alpha; ls -A -I '{pattern}'"),
            ".b~\n.hidden\nalpha\n",
        );
    }
    check(
        "touch .hidden .b~ alpha; ls -a --ignore='*'",
        ".\n..\n.b~\n.hidden\n",
    );
    check(
        "touch .hidden .b~ alpha; ls -A -I '.*'; ls -aF -I '.*'",
        "alpha\nalpha\n",
    );
}

#[test]
fn date_iso_format_never_consumes_a_following_set_option() {
    let dir = Work::new();
    for (script, safe) in [
        ("date -I", true),
        ("date -Iseconds", true),
        ("date -Iminutes", true),
        ("date -Ihours", true),
        ("date -Idate", true),
        ("date -Ins", true),
        ("date -uIseconds", true),
        ("date -s now", false),
        ("date -u -s now", false),
        ("date -us now", false),
        ("date --set=now", false),
        ("date -I -s now", false),
        ("date -uI --set=now", false),
        ("date -Iseconds -s now", false),
    ] {
        let out = dir
            .command()
            .args(["--check=read-only", "--json", "-c", script])
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(i32::from(!safe)),
            "{script}: {out:?}"
        );
        assert!(
            String::from_utf8_lossy(&out.stdout).contains(&format!("\"safe\":{safe}")),
            "{script}: {out:?}"
        );
    }
}
