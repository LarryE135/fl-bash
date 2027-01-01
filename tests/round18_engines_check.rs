//! Wave R18-1A. Exercise real pipelines, applet dispatch and read-only checks.
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::Duration;

fn shell() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
    cmd.env("FLASH_SH_JQ", "builtin")
        .env_remove("FLASH_SH_NO_INPROC")
        .env_remove("FLASH_SH_APPLET")
        .env_remove("FLASH_SH_ENCODED")
        .env_remove("FLASH_SH_EXTRA_FDS")
        .env_remove("BASH_ENV")
        .env("LC_ALL", "C.UTF-8");
    cmd
}

#[track_caller]
fn run(script: &str, code: i32) -> Output {
    let out = shell().args(["-c", script]).output().unwrap();
    assert_eq!(out.status.code(), Some(code), "{script}: {out:?}");
    out
}

#[track_caller]
fn check(script: &str, expected: &[u8]) {
    let out = run(script, 0);
    assert_eq!(out.stdout, expected, "{script}: {out:?}");
    assert!(out.stderr.is_empty(), "{script}: {out:?}");
}

#[test]
fn jq_deep_worker_filters() {
    let mut defs = String::from("def f0($x):$x; ");
    for i in 1..200 {
        defs.push_str(&format!("def f{i}($x):f{}($x)+1; ", i - 1));
        if i == 159 {
            check(
                &format!("set -o pipefail; echo 1 | jq '{defs}f159(.)' | cat"),
                b"160\n",
            );
        }
    }
    let file = std::env::temp_dir().join(format!("r18-{}-defs.jq", std::process::id()));
    fs::write(&file, format!("{defs}f199(.)")).unwrap();
    let out = shell()
        .args(["-c", r#"echo 1 | jq -f "$1""#, "_"])
        .arg(&file)
        .output()
        .unwrap();
    fs::remove_file(file).unwrap();
    match out.status.code() {
        Some(0) => assert_eq!(out.stdout, b"200\n"),
        Some(5) => assert!(String::from_utf8_lossy(&out.stderr).contains("nested too deeply")),
        _ => panic!("{out:?}"),
    }
    for (filter, expected) in [
        (vec!["1"; 500].join("+"), "500\n"),
        (vec!["."; 500].join("|"), "1\n"),
    ] {
        check(
            &format!("set -o pipefail; echo 1 | jq '{filter}' | cat"),
            expected.as_bytes(),
        );
    }
}

#[test]
fn jq_binding_contexts_and_arity() {
    for (filter, expected) in [
        ("0 | -1 as $x | [$x, $x+10]", "[-1,9]\n"),
        ("1 / 2 as $x | $x + 10", "10.5\n"),
        ("2 // 3 as $x | $x, 99", "2\n99\n"),
        (r#"{"a":0} | .a = 5 as $x | $x.a + 1"#, "6\n"),
        ("reduce -1 as $x (0; . + $x)", "-1\n"),
        ("foreach -1 as $x (0; . + $x; .)", "-1\n"),
        ("reduce 1+2 as $x (0; . + $x)", "3\n"),
        ("def add($x): . + $x; [1,2] | add", "3\n"),
        ("def length($x): $x; [1,2] | length, length(7)", "2\n7\n"),
    ] {
        check(&format!("jq -nc '{filter}'"), expected.as_bytes());
    }
    for filter in ["try 1 as $x | $x catch 0", "{a: 1 as $x | $x + 1}"] {
        run(&format!("jq -nc '{filter}'"), 3);
    }
}

#[test]
fn jq_computed_key_streams() {
    check(
        r#"jq -nc '{"a":1,"b":2} as {("a","b"): $v} | $v'"#,
        b"1\n2\n",
    );
    check(
        r#"jq -nc '[{"a":1,"b":2},3] as [{("a","b"): $v},$w] | [$v,$w]'"#,
        b"[1,3]\n[2,3]\n",
    );
    check(r#"jq -nc 'null as {("a","b"): $v} | $v'"#, b"null\nnull\n");
    check(r#"jq -nc '{"a":1} as {(empty): $v} | $v'"#, b"");
    check(
        r#"jq -nc 'limit(1; ({"a":1} as {("a",error("late")): $v} | $v))'"#,
        b"1\n",
    );
}

fn live(script: &str, records: &[&str]) {
    let mut child = shell()
        .args(["-c", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if tx.send(line.unwrap()).is_err() {
                break;
            }
        }
    });
    for &record in records {
        writeln!(stdin, "{record}").unwrap();
        stdin.flush().unwrap();
        let got = rx.recv_timeout(Duration::from_secs(5));
        if got.is_err() {
            drop(stdin);
            let _ = child.kill();
            let _ = child.wait();
            panic!("{script}: no output before EOF: {got:?}");
        }
        assert_eq!(got.unwrap(), record, "{script}");
    }
    drop(stdin);
    assert!(child.wait().unwrap().success(), "{script}");
    reader.join().unwrap();
    assert!(rx.try_recv().is_err());
}

#[test]
fn jq_null_input_streams_before_eof() {
    live(
        "jq -n --unbuffered -c inputs",
        &[r#"{"n":1}"#, r#"{"n":2}"#],
    );
    live("jq -n --unbuffered -c 'limit(1; inputs)'", &["1"]);
}

#[test]
fn grep_flushes_before_eof() {
    for mode in ["", "-F", "-E", "-P", "-Po"] {
        live(&format!("grep --line-buffered {mode} x"), &["x", "x"]);
    }
}

#[test]
fn argv_and_filenames_preserve_private_use_characters() {
    let pua = "\u{10ff7f}\u{10ff80}";
    for child in [false, true] {
        let mut cmd = shell();
        if child {
            cmd.env("FLASH_SH_NO_INPROC", "1");
        }
        let out = cmd
            .args([
                "-c",
                r#"
jq -nr --arg x "$1" --argjson y "\"$1\"" "[\$x,\$y,\"$1\"] | join(\":\")"
find Cargo.toml -printf "$1:%f\n"
"#,
                "_",
                pua,
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            out.stdout,
            format!("{pua}:{pua}:{pua}\n{pua}:Cargo.toml\n").as_bytes(),
            "{out:?}"
        );
    }
}

#[test]
fn pcre_octal_and_end_anchors() {
    check(r"printf 'A\n1\n0\n' | grep -Po '[\101]'", b"A\n");
    for pattern in [r"\377", r"[\377]", r"[\200-\377]"] {
        let expected: &[u8] = if pattern.contains('-') {
            b"\xff\n\xc3\xbf\n"
        } else {
            b"\xff\n"
        };
        check(
            &format!(r"printf '\377\n\303\277\n' | LC_ALL=C grep -Pa '{pattern}'"),
            expected,
        );
    }
    for pattern in [r"foo\Z", r"(?=f)foo\Z"] {
        check(
            &format!(r"printf 'foo\nfooZ\n' | grep -Po '{pattern}'"),
            b"foo\n",
        );
        check(
            &format!(r"printf 'foo\n\0foo\nbar\0' | grep -Pzo '{pattern}'"),
            b"foo\0",
        );
    }
}

#[test]
fn pcre_scoped_flags_and_empty_captures() {
    for flag in ["m", "s"] {
        check(
            &format!(r"printf 'aa\nbb\n' | grep -Po '(?{flag}J)(?:(?<x>a)|(?<x>b))\k<x>'"),
            b"aa\nbb\n",
        );
    }
    for pattern in ["(?m:^a)(?=b)b", "(?s:a)(?=b)b", "(?-s)(?=a)ab"] {
        check(&format!(r"printf 'ab\n' | grep -Po '{pattern}'"), b"ab\n");
    }
    check(
        r"printf 'x\na\nb\0' | grep -Pzo '(?m:^a)(?s:.)(?=b)b'",
        b"a\nb\0",
    );
    check(
        r"printf 'aYES\nYES\nNO\n' | grep -Po '(a*)?(?(1)YES|NO)'",
        b"aYES\nYES\nNO\n",
    );
}

#[test]
fn pcre_conditionals_and_subroutines() {
    for (pattern, data, expected) in [
        ("(?<x>a)?(?('x')b|c)", "ab c", "ab\nc\n"),
        ("(?:(?(1)b|a)|(x))", "ab x", "a\nx\n"),
        ("(?(?=a)ab|cd)", "ab cd", "ab\ncd\n"),
        ("(?(?=a)b|a)", "a ba", ""),
        ("(?(R)c|d)", "cd", "d\n"),
        ("(a)(?-1)", "aa", "aa\n"),
        ("(?<x>a)(?&x)", "aa", "aa\n"),
        ("(?P<x>a)(?P>x)", "aa", "aa\n"),
        (r"([a-z]\K[0-9])-(?1)", "a1-b2", "2\n"),
    ] {
        let script = format!(r#"echo '{data}' | grep -Po "{pattern}""#);
        let out = run(&script, i32::from(expected.is_empty()));
        assert_eq!(out.stdout, expected.as_bytes(), "{script}");
    }
    let nested = format!("{}x{}", "(".repeat(80), ")".repeat(80));
    check(
        &format!(r"echo '{nested}' | grep -Po '\((?:[^()]|(?R))*\)'"),
        format!("{nested}\n").as_bytes(),
    );
}

#[test]
fn awk_c_locale_offsets_and_raw_search() {
    check(
        r#"printf 'aéb中d\n' | LC_ALL=C awk '{m=match($0,/中/); print length($0),index($0,"b"),m,RSTART,RLENGTH; print match($0,/(中)/,a),a[1,"start"],a[1,"length"]}'"#,
        b"8 4 5 5 3\n5 5 3\n",
    );
    check(
        r#"LC_ALL=C awk 'BEGIN{s="aéb中d"; p="中"; print match(s,p),RLENGTH,index(s,"b")}'"#,
        b"5 3 4\n",
    );
    check(
        r#"printf '\364\217\276\200\n' | LC_ALL=C awk '{print index($0,"\200")}'"#,
        b"4\n",
    );
}

#[test]
fn awk_numeric_fields_and_csv_mode() {
    check(
        r#"printf -- '-0x10 +0x10 -010 +010\n' | awk --non-decimal-data '{print $1+0,$2+0,$3+0,$4+0}'"#,
        b"-16 16 -10 10\n",
    );
    check(
        r#"printf '  -0X10\n' | awk --non-decimal-data '{print $0+0}'"#,
        b"-16\n",
    );
    check(
        r#"awk --csv 'BEGIN{print PROCINFO["FS"],PROCINFO["CSV"]}'"#,
        b"FS 1\n",
    );
}

#[test]
fn find_numeric_ownership() {
    #[cfg(unix)]
    let (uid, gid) = {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::metadata("Cargo.toml").unwrap();
        (meta.uid(), meta.gid())
    };
    #[cfg(not(unix))]
    let (uid, gid) = (0, 0);
    check(
        &format!(
            "find Cargo.toml -uid {uid} -gid {gid} -user {uid} -group {gid} -uid -{} -gid -{}",
            uid + 1,
            gid + 1
        ),
        b"Cargo.toml\n",
    );
    check(&format!("find Cargo.toml -uid +{uid} -o -gid +{gid}"), b"");
    run("find Cargo.toml -gid 1.2", 1);
}

#[cfg(unix)]
#[test]
fn unix_ownership_and_dangling_link() {
    use std::os::unix::ffi::OsStrExt;
    check(
        "find / -maxdepth 0 -user root -group root ! -nouser ! -nogroup",
        b"/\n",
    );
    let dir = std::env::temp_dir().join(format!("r18-{}-links", std::process::id()));
    fs::create_dir(&dir).unwrap();
    std::os::unix::fs::symlink("missing", dir.join("dang")).unwrap();
    let name = std::ffi::OsStr::from_bytes(b"raw_\x80_\xf4\x8f\xbe\x80");
    fs::write(dir.join(name), b"").unwrap();
    let out = shell()
        .current_dir(&dir)
        .args(["-c", "sed -i --follow-symlinks s/a/b/ dang"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(4), "{out:?}");
    let out = shell()
        .current_dir(&dir)
        .args(["-c", r#"find "$1" -printf "$1:%f""#, "_"])
        .arg(name)
        .output()
        .unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        out.stdout,
        [name.as_bytes(), b":", name.as_bytes()].concat()
    );
}

fn policy(script: &str, safe: bool) {
    let out = shell()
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

#[test]
fn option_prefixes_preserve_read_only_boundaries() {
    for option in ["--o", "--t", "--fi", "--fil", "--com"] {
        for sep in [" ", "="] {
            policy(&format!("sort {option}{sep}/outside/out.txt in.txt"), false);
        }
    }
    for script in [
        "sort --key -- --o=out in",
        "sort --random-sou -- --o=out in",
        "sort --fie -- --o=out in",
        "sed --i s/a/b/ f",
        "sed --e='e echo bad' f",
        "sed --f program f",
        "sed --l 80 'w out' f",
        "sed --line=80 'w out' f",
        "awk --so='BEGIN{system(\"bad\")}'",
        "awk --fil program",
        "awk --inc lib '1'",
        "awk --lo lib '1'",
        "awk --a x=1 'BEGIN{print > \"out\"}'",
        "awk --fie : 'BEGIN{system(\"bad\")}'",
        "xargs --max-l sh echo",
        "xargs --max-lines=1 sh echo",
        "diff --rec a b",
        "diff --lab -- --rec a b",
        "diff -qr a b",
    ] {
        policy(script, false);
    }
    for script in [
        "sort --che data",
        "sort --fie : data",
        "sed --fo --e=p f",
        "sed --line 80 p f",
        "awk --so='1'",
        "awk --a x=1 --fie : '1'",
        "diff --report-identical-files a b",
        "diff -- --rec a",
        "diff --lab --rec a b",
    ] {
        policy(script, true);
    }
}

#[test]
fn wrapper_queries_never_execute_operands() {
    for script in [
        "command",
        "command -v foo",
        "command -V ls",
        "command -pv ls",
        "command -p -v ls",
        "env",
        "env -i",
        "env -u FOO",
        "env --unset=FOO",
        "env -0",
        "env -i0uFOO",
        "env FOO=bar",
    ] {
        policy(script, true);
    }
    for script in [
        "command rm f",
        "command -p rm",
        "command -- -v foo",
        "command ls -v",
        "env echo",
        "env -S echo",
        "env --split-string=echo",
        "env -C .",
        "env -iC.",
        "env PATH=/tmp",
        "env Path=x",
        "env FOO=1 echo",
        "env -- -i",
        "env -u FOO ls",
        "env BASH_ENV=f",
        "env FOO=*",
    ] {
        policy(script, false);
    }
}
