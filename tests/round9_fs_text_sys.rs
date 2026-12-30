//! Round 9 filesystem, text, system and Windows spawn regressions.
use std::fs;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

const EXE: &str = env!("CARGO_BIN_EXE_flash-sh");

fn run(script: &str, child: bool) -> Output {
    static ID: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "flash-r9-fs-{}-{}",
        std::process::id(),
        ID.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    let mut cmd = Command::new(EXE);
    cmd.current_dir(&dir)
        .args(["-c", script])
        .env("LC_ALL", "C")
        .env("TZ", "UTC-12")
        .env("TMPDIR", "leaked")
        .env_remove("FLASH_SH_APPLET")
        .env_remove("FLASH_SH_NO_INPROC");
    if child {
        cmd.env("FLASH_SH_NO_INPROC", "1");
    }
    let out = cmd.output().unwrap();
    fs::remove_dir_all(dir).unwrap();
    out
}

fn both(script: &str, expected: &[u8]) {
    for child in [false, true] {
        let out = run(script, child);
        assert!(
            out.status.success() && out.stderr.is_empty(),
            "child={child} {script}: {out:?}"
        );
        assert_eq!(out.stdout, expected, "child={child} {script}");
    }
}

#[test]
fn invalid_dates_are_diagnostics() {
    let mut cases = vec![
        "date -u -d '2024-01-01 + 10000000000000000 hours' +%F",
        "date -u -d '2024-01-01 + 9223372036854775807 weeks' +%F",
        "date -u -d '2024-01-01 + 9223372036854775807 years' +%F",
    ];
    if cfg!(windows) {
        cases.extend([
            "touch -d @2000000000000 f",
            "touch -d 99999-01-01 f",
            "touch -d @9223372036854775807 f",
            "touch r && touch -r r -d @9223372036854775807 f",
        ]);
    }
    for script in cases {
        let out = run(script, false);
        assert_eq!(out.status.code(), Some(1), "{script}: {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("invalid date"),
            "{out:?}"
        );
    }
}

#[test]
fn enormous_sleep_is_interruptible() {
    for n in ["1e20", "1e300", "18446744073709551616"] {
        let mut child = Command::new(EXE)
            .env("FLASH_SH_APPLET", "1")
            .args(["sleep", n])
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(150));
        assert_eq!(child.try_wait().unwrap(), None, "{n}");
        child.kill().unwrap();
        child.wait().unwrap();
    }
}

#[test]
fn date_width_years_and_weekdays() {
    both(r#"date -d @9223372036854775807 '+%F %T'
date -u -d '2024-01-01' '+[%10A][%10b][%12F][%10Z]'
date -u -d 69-01-01 +%F
date -u -d 68-12-31 +%F
date -u -d '2024-06-01 first monday' +%F
date -u -d 'second tuesday' +%u
date -u -d 'third monday' +%u
date -u -d 'fourth sunday' +%u
date -u -d 'fifth friday' +%u"#,
        b"292277026596-12-05 03:30:07\n[    Monday][       Jan][002024-01-01][       UTC]\n1969-01-01\n2068-12-31\n2024-06-01\n2\n1\n7\n5\n");
}

#[cfg(windows)]
#[test]
fn junction_with_trailing_slash() {
    both(
        r#"mkdir dir && echo ok >dir/a && cmd //c mklink //J j dir >/dev/null || exit 1
cp -r j/ one && cp -Pr j/ two && cp -a j/ three || exit 1
for f in one two three; do readlink "$f"; echo $?; cat "$f/a"; done
readlink j/; echo $?
test "$(readlink -f j/)" = "$(realpath dir)""#,
        b"1\nok\n1\nok\n1\nok\n1\n",
    );
}

#[cfg(windows)]
#[test]
fn inherited_tmpdir_is_a_fallback() {
    // run() supplies TMPDIR=leaked.
    let out = run(
        r#"mkdir leaked prefix tmp temp explicit
realpath --relative-to=. /tmp
TEMP="$PWD/prefix" realpath --relative-to=. /tmp
realpath --relative-to=. /tmp
export TMP="$PWD/tmp"; realpath --relative-to=. /tmp
export TEMP="$PWD/temp"; realpath --relative-to=. /tmp
export TMPDIR="$PWD/explicit"; realpath --relative-to=. /tmp"#,
        false,
    );
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    assert_eq!(out.stdout, b"leaked\nprefix\nleaked\ntmp\ntemp\nexplicit\n");
}

#[test]
fn diff_rejects_excessive_width_before_reading_files() {
    for (option, width) in [
        ("-y -W ", "18446744073709551615"),
        ("-y -W", "1048577"),
        ("-y --width=", "1048577"),
        ("-y --width ", "0"),
        ("-yW", "1048577"),
    ] {
        let out = run(&format!("diff {option}{width} a b"), false);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(out.stdout.is_empty(), "{out:?}");
        assert_eq!(
            out.stderr,
            format!("diff: invalid width '{width}'\n").as_bytes()
        );
    }
}

#[cfg(windows)]
#[test]
fn unset_parent_context() {
    both(
        r#"unset TMPDIR TZ
case "$(mktemp -u)" in *leaked*) exit 1;; esac
touch -d @0 f
case "$(ls -l --time-style=+%z f)" in *" $(date -d @0 +%z) f") echo ok;; esac"#,
        b"ok\n",
    );
    for child in [false, true] {
        let out = run("mktemp -u", child);
        assert!(out.stdout.starts_with(b"leaked/tmp."), "{out:?}");
    }
}

#[test]
fn relative_base_ls_and_du() {
    both(
        r#"mkdir a && test "$(realpath --relative-base=a --relative-to=. a)" = "$(realpath a)" || exit 1
printf '%1000s' x >f2; touch f10
ls -l -f f2
ls -d --file-type a
ls --sort=size f10 f2
ls --sort=version f10 f2
ls --sort=name f10 f2
ls --sort=extension --sort=none --sort=time f2
ls -l --si f2 | awk '{print $5}'
du --apparent-size -B K f10
du --apparent-size -BK f2
du --apparent-size -B1K f2
du -B 1B f2 2>/dev/null; echo $?"#,
        b"f2\na/\nf2\nf10\nf2\nf10\nf10\nf2\nf2\n1.0k\n0K\tf10\n1K\tf2\n1\tf2\n1\n",
    );
}

#[test]
fn env_split_unset() {
    both(
        r#"unset NOPE
env -S 'printf "<%s>\n" ${NOPE} x'
env -S 'printf "<%s>\n" "${NOPE}" x'"#,
        b"<x>\n<>\n<x>\n",
    );
}

#[cfg(windows)]
#[test]
fn env_pathext_and_interpreter() {
    both(
        r#"mkdir tools
printf '@echo cmd-%%1\r\n' > tools/safe.cmd
printf '@echo bat-%%1\r\n' > tools/safe.bat
printf '#!/bin/sh\necho "$TAG:$1"\n' >tools/script
env PATH=tools PATHEXT='.CMD;.BAT' safe x
env -C tools PATH=. PATHEXT='.BAT;.CMD' safe y
env PATH=tools TAG=ok script z
env PATH=tools cmd //c echo leaked 2>/dev/null; echo $?"#,
        b"cmd-x\r\nbat-y\r\nok:z\n127\n",
    );
}

#[cfg(windows)]
#[test]
fn env_raw_unicode_and_native_argv() {
    if Command::new("python").arg("-V").output().is_err() {
        return;
    }
    both(
        r#"env python -c 'import sys; print([hex(ord(c)) for c in sys.argv[1]])' $'\U0010FF7F\U0010FF80\U0010FFFF'"#,
        b"['0x10ff7f', '0x10ff80', '0x10ffff']\r\n",
    );
}

#[cfg(windows)]
#[test]
fn msys_argv_is_literal() {
    let printf = "C:/Program Files/Git/usr/bin/printf.exe";
    if !std::path::Path::new(printf).is_file() {
        return;
    }
    both(
        r#"printf 'FROM_ATFILE\n' >args; touch a
'C:/Program Files/Git/usr/bin/printf.exe' '<%s>\n' 'a"b' "a'b" '*' '?' '[a]' '{x,y}' '~' '@args' tail"#,
        b"<a\"b>\n<a'b>\n<*>\n<?>\n<[a]>\n<{x,y}>\n<~>\n<@args>\n<tail>\n",
    );
}

#[test]
fn extra_descriptors_across_applets() {
    both(
        r#"printf 'a\n' >f
cat /dev/fd/3 3<f
cmp /dev/fd/3 f 3<f || exit 1
nl /dev/fd/3 3<f
fold /dev/fd/3 3<f
comm -12 /dev/fd/3 /dev/fd/4 3<f 4<f
join /dev/fd/3 /dev/fd/4 3<f 4<f
shuf -o /dev/fd/11 /dev/fd/3 3<f 11>h; cat h
od -An -tx1 /dev/fd/3 3<f
awk '{print}' /dev/fd/3 3<f
sed -n p /dev/fd/3 3<f
grep a /dev/fd/3 3<f
paste /dev/fd/3 /dev/fd/4 3<f 4<f
printf yes | tee /dev/fd/12 12>t; cat t; echo
printf 'b\na\n' >f
sort -o /dev/fd/11 /dev/fd/3 3<f 11>g; cat g
uniq /dev/fd/3 /dev/fd/12 3<f 12>h; cat h
head -n1 /dev/fd/3 3<f
tail -n1 /dev/fd/3 3<f
wc -c /dev/fd/3 3<f | awk '{print $1}'
cut -c1 /dev/fd/3 3<f
tac /dev/fd/3 3<f
split -l1 /dev/fd/3 x 3<f; cat xaa xab
base64 /dev/fd/3 3<f"#,
        b"a\n     1\ta\na\na\na\na\n 61 0a\na\na\na\na\ta\nyesyes\na\nb\nb\na\nb\na\n4\nb\na\na\nb\nb\na\nYgphCg==\n",
    );
}

#[test]
fn cut_raw_delimiters() {
    both(
        r#"printf 'a\200b\200c\n' | cut -d $'\200' -f1,3 --output-delimiter=$'\377'
x=$(printf 'a:b:c\n' | cut -d: -f1,3 --output-delimiter $'\200'); printf '%s\n' "$x""#,
        b"a\xffc\na\x80c\n",
    );
}

#[test]
fn general_sort_byte_tail_and_overflow() {
    both(
        r#"printf 'inf\n1e400\n0x1p1024\n10 \377\n2\n-0x1p1024\n-1e400\n-inf\n0x1p1025\n' | sort -g"#,
        b"-inf\n-1e400\n-0x1p1024\n2\n10 \xff\n0x1p1024\n0x1p1025\n1e400\ninf\n",
    );
}

#[test]
fn gnu_sizes_and_octal() {
    both(
        r#"printf '%1100s' x >f
head -c kB f | wc -c
tail -c b f | wc -c
split -b K f; wc -c <xaa
for n in M G T TB TiB P E; do head -c "$n" f | wc -c; done
head -c ' 2' f | wc -c
head -c '2 ' f 2>/dev/null; echo $?
tail -c '2 ' f 2>/dev/null; echo $?
od -j 08 f 2>/dev/null; echo $?"#,
        b"1000\n512\n1024\n1100\n1100\n1100\n1100\n1100\n1100\n1100\n2\n1\n1\n1\n",
    );
}

#[test]
fn expr_parse_and_substr() {
    both(
        r#"expr ')' 2>/dev/null; echo $?
expr 1 '|' ')' 2>/dev/null; echo $?
expr a : '[[:bogus:]]' 2>err; echo $?
cat err
expr substr abc q 2; echo $?
expr substr abc 1 q; echo $?
expr + ')'"#,
        b"2\n2\n2\nexpr: Invalid character class name\n\n1\n\n1\n)\n",
    );
}

#[test]
fn seq_fractional_precision() {
    both(
        "seq -f '%.2f' 9007199254740992 0.5 9007199254740993",
        b"9007199254740992.00\n9007199254740992.50\n9007199254740993.00\n",
    );
}

#[test]
fn anchored_tac_join_and_split() {
    both(
        r#"printf 'xa\n' | tac -r -s '^a'
printf 'abxa\n' | tac -r -s '^a'
printf 'k\0' >f; join -t '' -o 0,1.1,2.1 -z f f
split --additional-suffix=bad/name </dev/null 2>/dev/null; echo $?"#,
        b"xa\nbxa\nak\nk\nk\x001\n",
    );
}

#[cfg(windows)]
#[test]
fn drive_relative_and_path_separators() {
    both(
        r#"dirname F:file.txt; basename F:file.txt .txt
split --additional-suffix 'bad\name' </dev/null 2>/dev/null; echo $?"#,
        b"F:\nfile\n1\n",
    );
}
