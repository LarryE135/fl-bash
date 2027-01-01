//! R15-2A search and text engine regressions. Exercise shell dispatch in both modes.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Work(PathBuf);

impl Work {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "flash-r15-search-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn put(&self, name: &str, data: &str) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    #[track_caller]
    fn run(&self, script: &str, child: bool, rc: i32) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
        cmd.current_dir(&self.0)
            .env("LC_ALL", "C")
            .env("TZ", "UTC")
            .env_remove("BASH_ENV")
            .env_remove("FLASH_SH_APPLET")
            .env_remove("FLASH_SH_NO_INPROC")
            .env_remove("FLASH_SH_EXTRA_FDS")
            .env_remove("FLASH_SH_ENCODED")
            .stdin(Stdio::null());
        if child {
            cmd.env("FLASH_SH_NO_INPROC", "1");
        }
        let out = cmd.args(["-c", script]).output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(rc),
            "{script} child={child} {out:?}"
        );
        out
    }

    #[track_caller]
    fn both(&self, script: &str, rc: i32, expected: &[u8]) {
        for child in [false, true] {
            let out = self.run(script, child, rc);
            assert_eq!(out.stdout, expected, "{script} child={child} {out:?}");
            assert!(out.stderr.is_empty(), "{script} child={child} {out:?}");
        }
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn anchored_lookbehind_at_eof() {
    let w = Work::new();
    for pattern in ["(?<=^)foo", "(?<=$)foo"] {
        w.both(&format!(r"printf 'xfoo\n' | grep -P '{pattern}'"), 1, b"");
    }
    w.both(r"printf 'foo\n' | grep -P '(?<=^)foo'", 0, b"foo\n");
}

#[test]
fn xargs_fallback_inherits_streams_and_working_directory() {
    let w = Work::new();
    w.put("sub/f", "x\n");
    w.put("sub/s.sed", "s/x/y/\n");
    w.both(
        r"cd sub && printf 'f\n' | xargs sed -f s.sed >out; echo rc=$?; cat out",
        0,
        b"rc=0\ny\n",
    );
    w.both(r"cd sub && printf 'f\n' | xargs sed --fil=s.sed", 0, b"y\n");
    w.both(
        r"printf 'f\n' | xargs sed -f absent 2>err; echo rc=$?; test -s err",
        0,
        b"rc=123\n",
    );
}

#[test]
fn awk_dynamic_environ_and_field_types() {
    let w = Work::new();
    w.both(
        r#"TZ=UTC0 awk 'BEGIN{print SYMTAB["\x45NVIRON"]["TZ"]}'"#,
        0,
        b"UTC0\n",
    );
    w.both(r#"printf '1\n' | awk '{print typeof($1),typeof($2),typeof($(NF+1)); $2="";print typeof($2)}'"#,
        0, b"strnum unassigned unassigned\nstring\n");
}

#[test]
fn sed_requires_text_and_honors_locale() {
    let w = Work::new();
    for cmd in ["a", "i", "c", "a   ", "i\t", "c "] {
        for child in [false, true] {
            let out = w.run(&format!("printf a | sed '{cmd}'"), child, 1);
            assert!(out.stdout.is_empty());
            assert!(String::from_utf8_lossy(&out.stderr).contains(r"expected \ after"));
        }
    }
    w.put("in", "aéb\n");
    for cmd in [
        "sed 's/a*/X/g' in",
        "sed 's/a*/X/g;:x' in",
        "cat in | sed 's/a*/X/g'",
    ] {
        w.both(cmd, 0, b"X\xc3X\xa9XbX\n");
    }
    w.both(r"printf 'a\n' | sed 'a text'", 0, b"a\ntext\n");
}

#[test]
fn exit_status_is_eight_bits() {
    Work::new().both(
        r"printf 'a\n' | sed 'q 256'; echo $?
printf a | sed 'Q 257'; echo $?
printf a | sed 'Q 300'; echo $?
awk 'BEGIN{exit 256}'; echo $?
awk 'BEGIN{exit 257}'; echo $?
awk 'BEGIN{exit -1}'; echo $?",
        0,
        b"a\n0\n1\n44\n0\n1\n255\n",
    );
}

#[test]
fn sed_awk_long_options() {
    let w = Work::new();
    w.put("in", "a:b\n");
    w.put("s", "s/a/z/\n");
    w.put("p", "{print n,$1}\n");
    w.both(
        "sed --quie --unbuf --reg --expr=1p in; sed --sil --pos --fil=s -e p in",
        0,
        b"a:b\nz:b\n",
    );
    w.both("sed --in-pl --fol 's/a/a/' in; cat in", 0, b"a:b\n");
    w.both(
        "awk --field-sep=: --ass n=5 --fil=p in; awk --fie : --sou='{print $2}' in",
        0,
        b"5 a\nb\n",
    );
    w.both(
        r#"printf 'a,"b,c","d""e"\n' | awk --csv '{print NF,$2,$3}'"#,
        0,
        b"3 b,c d\"e\n",
    );
    w.both(
        r#"printf 'a,"b\nc",d\n' | awk --csv '{print NF,split($0,a),a[2]}'"#,
        0,
        b"3 3 b\nc\n",
    );
    w.both(
        r"printf '010 0x10\n' | awk --non-decimal-data '{print $1+0,$2+0}'",
        0,
        b"8 16\n",
    );
    w.both(
        "awk --sandbox --use-lc-numeric --characters-as-bytes --lint 'BEGIN{print 1}'",
        0,
        b"1\n",
    );
    for (cmd, rc) in [
        ("sed --s p in", 1),
        ("awk --fi=p in", 2),
        (r#"awk --sandbox 'BEGIN{print "x" > "out"}'"#, 2),
    ] {
        assert!(!w.run(cmd, false, rc).stderr.is_empty());
    }
    assert!(!w.0.join("out").exists());
}

#[test]
fn static_option_resolution() {
    for (script, rc) in [
        ("sed --quie --fol --expr=1p in", 0),
        ("sed --in-pl p in", 1),
        ("sed --fil=s in", 1),
        ("sed --expr='w out' in", 1),
        ("awk --field-sep : --ass n=5 --sou='{print $1}' in", 0),
        ("awk --fil=p in", 1),
        (r#"awk --sou 'BEGIN{print 1 > "out"}'"#, 1),
        ("awk --fi=p in", 1),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_flash-sh"))
            .args(["--check=read-only", "--json", "-c", script])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(rc), "{script} {out:?}");
    }
}

#[test]
fn pcre_escapes() {
    let w = Work::new();
    for (s, expected) in [
        (r"printf 'abc x\n' | grep -P '\Aabc(?= )'", &b"abc x\n"[..]),
        (r"printf ' x\n' | grep -oP '\h(?=x)'", b" \n"),
        (r"printf ' x\n' | grep -oP '\h'", b" \n"),
        (r"printf '\rx\n' | grep -oP '\R(?=x)'", b"\r\n"),
        (r"printf '\033x\n' | grep -oP '\e(?=x)'", b"\x1b\n"),
        (r"printf 'x\ry\n' | grep -oP '\H\v\V'", b"x\ry\n"),
        (r"printf 'aAb\n' | grep -P 'a\101b'", b"aAb\n"),
        (r"printf 'a\bb\n' | grep -P 'a\10b'", b"a\x08b\n"),
        (
            r"printf 'abcdefghijj\n' | grep -P '(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)\10'",
            b"abcdefghijj\n",
        ),
    ] {
        w.both(s, 0, expected);
    }
    w.both(r"printf 'A \n' | grep -P '\A(?= )'", 1, b"");
    // R20-A2-12 added real PCRE Unicode property support (\p{L}, \P{L}); verify
    // genuine property matching and that unknown properties still fail with rc=2.
    w.both(r"printf '123café456\n' | LC_ALL=C.UTF-8 grep -oP '\p{L}+'", 0, "café\n".as_bytes());
    w.both(r"printf '1x\npx\n' | grep -oP '\P{L}(?=x)'", 0, b"1\n");
    assert!(!w
        .run("printf p | grep -P '\\p{NotAProp}'", false, 2)
        .stderr
        .is_empty());
}

#[test]
fn pcre_group_syntax_and_flags() {
    let w = Work::new();
    for (text, pat, expected) in [
        ("ab ac c", "(a)?(?(1)b|c)", "ab\nc\nc\n"),
        ("ab c", "(?<x>a)?(?(x)b|c)", "ab\nc\n"),
        ("aabc", "^(a|ab)(?1)c$", "aabc\n"),
        ("aabb", "(a(?1)?b)", "aabb\n"),
        ("aaabbb", "a(?R)?b", "aaabbb\n"),
        ("aabb", "a(?0)?b", "aabb\n"),
        ("aa bb", r"(?|(a)|(b))\1", "aa\nbb\n"),
        ("aa bb", r"(?J)(?:(?<x>a)|(?<x>b))\k<x>", "aa\nbb\n"),
        ("aaa", "(?U)a+(?=a)", "a\na\n"),
        ("aaa", "(?U:a+)(?=a)", "a\na\n"),
        ("aaa", "(?U)(?-U)a+(?=a)", "aa\n"),
        ("aba", r"(?U)(a).+?\1|(?U)a.+(?=a)", "aba\n"),
    ] {
        w.both(
            &format!("printf '{text}' | grep -Po '{pat}'"),
            0,
            expected.as_bytes(),
        );
    }
    w.both("printf a | grep -P '(?R)'", 1, b"");
}

#[test]
fn bre_ere_unknown_escapes() {
    for opt in ["-E", "-G"] {
        Work::new().both(&format!(r"printf 'Kh\n' | grep {opt} '\K\h'"), 0, b"Kh\n");
    }
}

#[test]
fn find_directives_and_dialects() {
    let w = Work::new();
    w.put("p/a.txt", "abc");
    w.both(r"find p/a.txt -printf '%010s\n'", 0, b"0000000003\n");
    for dialect in ["grep", "posix-minimal-basic"] {
        w.both(
            &format!("find p -regextype {dialect} -regex '.*txt'"),
            0,
            b"p/a.txt\n",
        );
    }
    w.both(
        r"touch -d @1600000000 p/a.txt; find p/a.txt -printf '%T+|%Tk|%Tl|%Tq|%Tr%Tn'",
        0,
        b"2020-09-13+12:26:40.0000000000|12|12|3|12:26:40 PM\n",
    );
    let out = w.run("find p/a.txt -printf '%D|%F|%g|%G|%S|%u|%U'", false, 0);
    let text = String::from_utf8(out.stdout).unwrap();
    let parts: Vec<_> = text.split('|').collect();
    assert_eq!(parts.len(), 7);
    assert!(parts.iter().all(|s| !s.is_empty()));
    for i in [0, 3, 6] {
        parts[i].parse::<u64>().unwrap();
    }
    parts[4].parse::<f64>().unwrap();
    // Locked unit test src/tests.rs:1120 requires unsupported -printf %Q to fail (rc != 0).
    let out = w.run(r"find p/a.txt -printf '%Q\n'", false, 1);
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("unsupported -printf directive"));
}

#[test]
fn diff_formats_and_prefixes() {
    let w = Work::new();
    w.put("a", "old\nsame\n");
    w.put("b", "new\nsame\n");
    w.both("diff --brie a b", 1, b"Files a and b differ\n");
    w.both(
        "diff --norm --palette=xy --suppress-blank-empty a b",
        1,
        b"1c1\n< old\n---\n> new\n",
    );
    w.both(
        "diff --old-group-format='O%<' --new-group-format='N%>' --unchanged-group-format='E%=' a b",
        1,
        b"Oold\nNnew\nEsame\n",
    );
    w.both("diff --line-format='[%l]' a b", 1, b"[old][new][same]");
    w.both(
        "diff --old-line-format='O%L' --new-line-format='N%L' --unchanged-line-format='=%L' a b",
        1,
        b"Oold\nNnew\n=same\n",
    );
    for opt in ["--unif", "--side-by"] {
        w.run(&format!("diff {opt} a b"), false, 1);
    }
    w.run("diff --un a b", false, 2);
}

#[test]
fn diff_directory_case_and_absent_tree() {
    let w = Work::new();
    w.put("a/file", "x\n");
    w.put("b/FILE", "x\n");
    w.both("diff --ignore-file-name-case a b", 0, b"");
    w.run(
        "diff --ignore-file-name-case --no-ignore-file-name-case a b",
        false,
        1,
    );
    w.put("a/sub/f", "y\n");
    w.both(
        "diff -rN a missing",
        1,
        b"diff -rN a/file missing/file\n1d0\n< x\ndiff -rN a/sub/f missing/sub/f\n1d0\n< y\n",
    );
    w.both(
        "diff -N a missing",
        1,
        b"diff -N a/file missing/file\n1d0\n< x\nCommon subdirectories: a/sub and missing/sub\n",
    );
    w.both(
        "diff -rN missing b",
        1,
        b"diff -rN missing/FILE b/FILE\n0a1\n> x\n",
    );
}

#[test]
fn xargs_crlf_delimiters_and_long_options() {
    let w = Work::new();
    w.both(
        r"printf 'a\r\n' | xargs -I{} printf '%s\n' '{}'",
        0,
        b"a\r\n",
    );
    w.both(
        r"printf 'a b\r\nc d\r\n' | xargs -L1 printf '[%s]\n'",
        0,
        b"[a]\n[b\r]\n[c]\n[d\r]\n",
    );
    w.both(r"printf 'aAbAc' | xargs --del='\x041' echo", 0, b"a b c\n");
    w.both(r"printf 'a!b!c' | xargs -d '\0041' echo", 0, b"a b c\n");
    w.both(r"printf 'a\0b\0' | xargs -d '\x' echo", 0, b"a b\n");
    w.both(r"printf 'a b c' | xargs --max-a=2 echo", 0, b"a b\nc\n");
    w.both("printf '' | xargs --no-run echo", 0, b"");
    w.both("printf '' | xargs -I '' echo", 0, b"");
    w.run("printf data | xargs -I '' echo", false, 1);
    w.run("printf data | xargs --max=2 echo", false, 1);
}
