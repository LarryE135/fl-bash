//! Round 8 system, text, and checksum applet regressions.
use std::fs;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

fn run(script: &str, subprocess: bool) -> Output {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "flash-sh-text-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
    cmd.current_dir(&dir)
        .args(["-c", script])
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .env_remove("FLASH_SH_APPLET")
        .env_remove("FLASH_SH_NO_INPROC");
    if subprocess {
        cmd.env("FLASH_SH_NO_INPROC", "1");
    }
    let out = cmd.output().unwrap();
    fs::remove_dir_all(dir).unwrap();
    out
}

fn check(script: &str, expected: &str) {
    let out = run(script, false);
    assert!(
        out.status.success() && out.stderr.is_empty(),
        "{script}: {out:?}"
    );
    assert_eq!(out.stdout, expected.as_bytes(), "{script}");
}

#[test]
fn date_input_and_formatting() {
    check(
        r#"s=$(date -u -d '2024-06-15 08:09:10.123456789' -Ins)
date -u -d "$s" '+%F %T.%N'
touch -d '2024-01-01T12:00:00,500000000Z' f && date -u -r f '+%T.%N'
date -u -d 'UTC 2024-01-01T12:00:00' '+%T'
date -u -d 'TZ="UTC-8" 2024-06-01 12:00' '+%T'
date -u -d '2024-01-01 +1month' +%F
date -u -d '2024-01-01 + 1 week' +%F
date -u -d '2024-02-29 23:59:59 + 1 second' '+%F %T'
date -u -d '@0' '+%#a %#A %#b %#B %#p %#Z %^P %#P %^c %03u %03w %Ec %Oy'"#,
        "2024-06-15 08:09:10.123456789\n12:00:00.500000000\n12:00:00\n04:00:00\n\
         2024-02-01\n2024-01-08\n2024-02-29 23:00:00\n\
         THU THURSDAY JAN JANUARY am utc am am THU JAN  1 00:00:00 1970 004 004 Thu Jan  1 00:00:00 1970 70\n",
    );
    for spec in [
        "@-.5",
        "12:00+99:99",
        "12:00+00:60",
        "12:00+08:00:30",
        "12:00 +08:00:30",
    ] {
        let out = run(&format!("date -u -d '{spec}' +%s"), false);
        assert_eq!(out.status.code(), Some(1), "{spec}: {out:?}");
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn timezone_transition_dates_and_offsets() {
    check(
        r#"TZ=America/New_York date -d '2006-03-20 12:00 UTC' '+%T %Z %z'
TZ=America/New_York date -d '2006-04-02 07:00 UTC' '+%T %Z %z'
TZ=America/New_York date -d '2006-10-29 06:00 UTC' '+%T %Z %z'
TZ='CET-1CEST,M3.5.0,M10.5.0/3' date -d '2024-03-17 12:00 UTC' '+%T %Z %z'
TZ='CET-1CEST,M3.5.0,M10.5.0/3' date -d '2024-10-27 00:59 UTC' '+%T %Z %z'
TZ='CET-1CEST,M3.5.0,M10.5.0/3' date -d '2024-10-27 01:00 UTC' '+%T %Z %z'
TZ='EST5EDT3,M3.2.0,M11.1.0' date -d '2024-06-15 12:00 UTC' '+%T %Z %z'
TZ='<+03>-3<+04>,M10.1.0,M4.1.0' date -d '2024-01-15 12:00 UTC' '+%T %Z %z'
TZ='STD0DST,J60/0,J300/1' date -d '2024-02-29 12:00 UTC' '+%T %Z %z'
TZ='STD0DST,59/0,300/1' date -d '2024-02-29 12:00 UTC' '+%T %Z %z'"#,
        "07:00:00 EST -0500\n03:00:00 EDT -0400\n01:00:00 EST -0500\n\
         13:00:00 CET +0100\n02:59:00 CEST +0200\n02:00:00 CET +0100\n\
         09:00:00 EDT -0300\n16:00:00 +04 +0400\n12:00:00 STD +0000\n13:00:00 DST +0100\n",
    );
}

#[test]
fn env_escapes_and_account_name() {
    check(
        r#"env -S 'printf "<%s>\n" a\_b "c\_d" K=x\_y'
env -S 'K=a\_b printenv K'
env =val true || exit 1
u=$(whoami --) && test -n "$u" && test "$u" = "$(USERNAME=spoof USER=spoof LOGNAME=spoof whoami)""#,
        "<a>\n<b>\n<c d>\n<K=x>\n<y>\na b\n",
    );
}

#[test]
fn shuf_streams_and_consumes_only_required_entropy() {
    check(
        r#"shuf -r -e a b | head -n 50000 | wc -l
shuf -r -i 1-2 | head -n 50000 | wc -l
shuf -i 1-0 && shuf -e only --random-source=/dev/null
shuf -i 7-7 -rn2 --random-source=/dev/null
printf '\0' > random
shuf -rn8 -e a b --random-source=random | tr -d '\n'"#,
        "50000\n50000\nonly\n7\n7\naaaaaaaa",
    );
    let out = run(
        "printf 1234 >short; shuf -rn100 -e a b --random-source=short >/dev/null",
        false,
    );
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(out.stderr, b"shuf: 'short': end of file\n");
}

#[test]
fn general_sort_keeps_distinct_overflows() {
    check(
        r#"printf '1e500\n1e400\n1e1000\n-inf\n-1e500\n-1e400\n-10e399\n1.02e400\n1e300\ninf\n10e399\n' | sort -gu
printf 'A 1e500\nB 1e1000\nC 1e400\n' | sort -k2,2g"#,
        "-inf\n-1e500\n-1e400\n1e300\n1e400\n1.02e400\n1e500\n1e1000\ninf\nC 1e400\nA 1e500\nB 1e1000\n",
    );
}

#[test]
fn tac_operators_and_signed_nl_increments() {
    check(
        r#"printf '1a2b3' | tac -r -s '\(a\|b\)'; echo
printf '1a2b3' | tac -r -s 'a|b'; echo
printf '1a2a3' | tac -r -s '(a)'; echo
printf 'a\nb\nc\n' | nl -w1 -v 1 -i -2
printf 'a\nb\n' | nl -w1 -i 0"#,
        "32b1a\n1a2b3\n1a2a3\n1\ta\n-1\tb\n-3\tc\n1\ta\n1\tb\n",
    );
    check(&format!("printf abc | base64 -w {}", usize::MAX), "YWJj\n");
}

#[test]
fn comm_checks_first_unpaired_line() {
    let out = run(r"comm <(printf 'c\nb\na\n') <(printf 'c\nb\nx\n')", false);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(out.stdout, b"\t\tc\n\t\tb\na\n\tx\n");
    assert_eq!(
        out.stderr,
        b"comm: file 1 is not in sorted order\ncomm: input is not in sorted order\n"
    );
    check(
        r"comm -i <(printf 'b\na\n') <(printf 'B\nA\n')",
        "\t\tb\n\t\ta\n",
    );
}

#[test]
fn drive_and_double_slash_roots() {
    check(
        "dirname // //server //server/share ///; basename //",
        "//\n//\n//server\n/\n//\n",
    );
    #[cfg(windows)]
    check(
        r"dirname C:/ 'C:\' C:; basename -a C:/ 'C:\' C:",
        &"C:\n".repeat(6),
    );
}

#[test]
fn checksum_list_bytes_warnings_and_stdin() {
    for sum in ["md5sum", "sha256sum"] {
        let out = run(
            &format!(r"printf x >f; printf '# \xff\n\xfe\n' >list; {sum} f >>list; {sum} -cw list"),
            false,
        );
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, b"f: OK\n");
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(err.contains("list: 2: improperly formatted"));
        assert!(err.ends_with("WARNING: 1 line is improperly formatted\n"));
        let out = run(&format!("{sum} </dev/null | {sum} -c"), false);
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        check(
            &format!("{sum} </dev/null >list; {sum} -c list </dev/null"),
            "-: OK\n",
        );
    }
}

#[test]
fn cmp_width_locale_and_verbose_eof() {
    for subprocess in [false, true] {
        let out = run(
            r"printf a123456789x >a; printf b123456789y >b
LC_ALL=C cmp a b; cmp -l a b; cmp -lb <(printf a) <(printf b)
printf 'xy\n' >short; printf 'xy\nz' >long; cmp -l short long",
            subprocess,
        );
        assert_eq!(out.status.code(), Some(1));
        assert_eq!(out.stdout, b"a b differ: char 1, line 1\n 1 141 142\n11 170 171\n                  1 141 a    142 b\n");
        assert_eq!(out.stderr, b"cmp: EOF on 'short' after byte 3\n");
    }
}

#[test]
fn awk_collapses_only_redundant_parentheses() {
    let script = format!(
        "awk 'BEGIN {{ print {}1{}; print ((2)+(7))*3, ((2+7)*3) }}'",
        "(".repeat(3000),
        ")".repeat(3000)
    );
    check(&script, "1\n27 27\n");
}
