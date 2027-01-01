//! Round 21 applet parity. Check bytes and status across both shell dispatch paths.
use std::io::Write;
use std::process::{Command, Output, Stdio};

fn invoke(external: bool, posix: bool, args: &[&str], input: &[u8]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
    for key in [
        "FLASH_SH_APPLET",
        "FLASH_SH_ENCODED",
        "FLASH_SH_EXTRA_FDS",
        "FLASH_SH_NO_INPROC",
        "BASH_ENV",
        "POSIXLY_CORRECT",
        "GREP_COLORS",
    ] {
        cmd.env_remove(key);
    }
    cmd.env("LC_ALL", "C.UTF-8");
    if external {
        cmd.env("FLASH_SH_NO_INPROC", "1");
    }
    if posix {
        cmd.env("POSIXLY_CORRECT", "");
    }
    let mut child = cmd
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if !input.is_empty() {
        if let Err(err) = child.stdin.take().unwrap().write_all(input) {
            assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe, "{args:?}: {err}");
        }
    } else {
        drop(child.stdin.take());
    }
    child.wait_with_output().unwrap()
}

#[track_caller]
fn expect(script: &str, input: &[u8], status: i32, stdout: &[u8]) {
    for external in [false, true] {
        let out = invoke(external, false, &["-c", script], input);
        assert_eq!(
            out.status.code(),
            Some(status),
            "{script} external={external}: {out:?}"
        );
        assert_eq!(out.stdout, stdout, "{script} external={external}: {out:?}");
        if status != 0 {
            assert!(!out.stderr.is_empty(), "{script}");
        }
    }
}

#[test]
fn strtonum_preserves_numeric_fields_and_split_values() {
    expect(
        r#"awk '{print typeof($1),typeof($2),strtonum($1),strtonum($2),strtonum("077");split($0,a," ");print strtonum(a[1]),strtonum(a[2])}'"#,
        b"077 0x10\n",
        0,
        b"strnum string 77 16 63\n77 16\n",
    );
    expect(
        r#"awk --non-decimal-data '{print strtonum($1),strtonum($2)}'"#,
        b"077 0x10\n",
        0,
        b"63 16\n",
    );
}

#[test]
fn initial_addition_to_unset_array_has_positive_zero() {
    for (op, input) in [("-= $2", "k,0\n"), ("+= $2", "k,-0\n"), ("-= 0", "k,1\n")] {
        expect(
            &format!(r#"awk -F, '{{ s[$1] {op} }} END{{ for(k in s) printf "%s=%g\n",k,s[k] }}'"#),
            input.as_bytes(),
            0,
            b"k=0\n",
        );
        expect(
            &format!(r#"awk -F, '{{ s[$1] {op}; printf "%g %g\n",s[$1],(t[$1] {op}) }}'"#),
            input.as_bytes(),
            0,
            b"0 0\n",
        );
    }
}

#[test]
fn fieldwidths_counts_raw_bytes_in_c_locale() {
    let program = r#"awk 'BEGIN{FIELDWIDTHS="2 3 *"} {printf "(%d):",NF; for(i=1;i<=NF;i++) printf "%d,",length($i); print ""; print $1 $2 $3}'"#;
    expect(
        &format!("LC_ALL=C {program}"),
        "aé世bc\n".as_bytes(),
        0,
        "(3):2,3,3,\naé世bc\n".as_bytes(),
    );
    expect(
        program,
        "aé世bc\n".as_bytes(),
        0,
        "(2):2,3,\naé世bc\n".as_bytes(),
    );
    expect(
        r#"LC_ALL=C awk 'BEGIN{FIELDWIDTHS="1:2 *"} {printf "<%s><%s>",$1,$2}'"#,
        b"x\xff\x80y\n",
        0,
        b"<\xff\x80><y>",
    );
}

#[test]
fn pattern_only_rules_require_a_terminator() {
    for keyword in ["BEGIN", "END", "BEGINFILE", "ENDFILE"] {
        expect(
            &format!("awk '!seen[$1]++ {keyword}{{print NR}}'"),
            b"x\n",
            1,
            b"",
        );
    }
    for sep in [";", "\n"] {
        expect(
            &format!("awk '!seen[$1]++{sep} END{{print NR}}'"),
            b"x\nx\n",
            0,
            b"x\n2\n",
        );
    }
    expect("awk '1'", b"x\n", 0, b"x\n");
}

#[test]
fn typed_regexps_are_values_and_work_in_regex_builtins() {
    expect(
        r##"awk 'function use(p) { return ("abc" ~ p) }
        BEGIN {
            r = @/^[a-z]+$/; print ("abc" ~ r), typeof(r), use(r)
            a[1] = @/([a-z]+)/; r = a[1]; x = "ab12cd"
            print typeof(a[1]), match(x,r,m), m[1]
            print gensub(r,"[\\1]","g",x)
            print sub(r,"#",x), x
            print gsub(r,"!",x), x
            print patsplit("ab:cd",f,r), f[2]
            q = @/[:,]/; print split("a:b,c",z,q), z[2]
            print typeof(@/a/), ("a/b" ~ @/a\/b/)
        }'"##,
        b"",
        0,
        b"1 regexp 1\nregexp 1 ab\n[ab]12[cd]\n1 #12cd\n1 #12!\n2 cd\n3 b\nregexp 1\n",
    );
}

#[test]
fn regex_captures_and_fields_preserve_escaped_unicode_scalars() {
    for ch in ['\u{10ff7f}', '\u{10ff80}', '\u{10ffff}'] {
        let input = format!("b{ch}c\n");
        for (script, expected) in [
            (
                r#"awk '{match($0,/b(.)/,m); printf "%s",m[1]}'"#,
                ch.to_string(),
            ),
            (
                r#"awk '{printf "%s",gensub(/b(.)/,"[\\1]",1,$0)}'"#,
                format!("[{ch}]c"),
            ),
            (
                r#"awk '{print patsplit($0,a,/./),a[2]}'"#,
                format!("3 {ch}\n"),
            ),
            (
                r#"awk 'BEGIN{FPAT="."} {print NF,$2}'"#,
                format!("3 {ch}\n"),
            ),
            (
                r#"awk '{s=$0; r=@/(.)(c)/; print match(s,r,m),RLENGTH,m[1],m[2,"start"],m[1,"length"]}'"#,
                format!("2 2 {ch} 3 1\n"),
            ),
            (
                r#"awk '{gsub(/./,"[&]");print}'"#,
                format!("[b][{ch}][c]\n"),
            ),
        ] {
            expect(script, input.as_bytes(), 0, expected.as_bytes());
        }
    }
}

#[test]
fn raw_byte_regexps_skip_the_escaped_unicode_partner() {
    expect(
        r#"awk '{print match($0,/\x80/),gensub(/\x80/,"X","g",$0)}'"#,
        b"\xf4\x8f\xbe\x80Z\n\xf4\x8f\xbe\x80\x80\n",
        0,
        "0 \u{10ff80}Z\n2 \u{10ff80}X\n".as_bytes(),
    );
}

#[cfg(unix)]
#[test]
fn unix_tunnel_and_invalid_byte_in_one_record() {
    expect(
        r#"awk '{match($0,/b(.)/,a);printf "%s",a[1]}'"#,
        b"\xffb\xf4\x8f\xbe\x80c\n",
        0,
        b"\xf4\x8f\xbe\x80",
    );
    expect(
        r#"LC_ALL=C awk 'BEGIN{FIELDWIDTHS="2 2 *"} {printf "%s%s%s",$1,$2,$3}'"#,
        b"\xff\xf4\x8f\xbe\x80\n",
        0,
        b"\xff\xf4\x8f\xbe\x80",
    );
}

#[test]
fn sed_next_at_eof_observes_environment_and_keeps_gnu_syntax() {
    let input = b"one\ntwo\nthree\nfour\nfive\n";
    for prefix in ["", "cat | ", r"printf 'one\ntwo\nthree\nfour\nfive\n' | "] {
        let script = format!(r#"{prefix}sed 'N; s/\n/|/'"#);
        for external in [false, true] {
            for (process, setup, tail) in [
                (false, "", true),
                (true, "", false),
                (false, "export POSIXLY_CORRECT=1; ", false),
                (true, "unset POSIXLY_CORRECT; ", true),
            ] {
                let cmd = format!("{setup}{script}");
                let stdin = if prefix.starts_with("printf") {
                    &[][..]
                } else {
                    &input[..]
                };
                let out = invoke(external, process, &["-c", &cmd], stdin);
                assert!(out.status.success(), "{cmd}: {out:?}");
                let expected = if tail {
                    "one|two\nthree|four\nfive\n"
                } else {
                    "one|two\nthree|four\n"
                };
                assert_eq!(
                    out.stdout,
                    expected.as_bytes(),
                    "{cmd} external={external}, process={process}"
                );
            }
        }
    }
    expect(
        "POSIXLY_CORRECT=1 sed 'T done; d; :done'",
        b"x\n",
        0,
        b"x\n",
    );
    expect("sed --posix 'T done; d; :done'", b"x\n", 1, b"");
    expect("sed --posix N", b"x\n", 0, b"");
}

#[test]
fn ere_leading_intervals_only_at_branch_boundaries() {
    for (pattern, expected) in [
        ("({2})a", "a\n"),
        ("b|{2}a", "a\nb\n"),
        ("a|{,}", "a\nb\n"),
        ("({,})a", "a\n"),
        ("(b|{2,3}a)", "a\nb\n"),
    ] {
        expect(
            &format!("grep -E '{pattern}'"),
            b"a\nb\n",
            0,
            expected.as_bytes(),
        );
    }
    expect(
        r#"grep -E '\|{2}a|\({2}b'"#,
        b"|a\n||a\n(b\n((b\n",
        0,
        b"||a\n((b\n",
    );
    expect("grep -E 'a|{3,2}b'", b"a\n", 2, b"");
}

#[test]
fn pcre_negated_and_named_properties() {
    for (pattern, expected) in [
        (r"\p{^Lu}", "a\n \nα\n日\n"),
        (r"\P{^Lu}", "A\n"),
        (r"[\p{^Lu}]", "a\n \nα\n日\n"),
        (r"\p{ASCII}", "a\nA\n \n"),
        (r"\p{Any}", "a\nA\n \nα\n日\n"),
        (r"\p{LC}", "a\nA\nα\n"),
        (r"\p{L&}", "a\nA\nα\n"),
        (r"\p{cAsEd_LeTtEr}", "a\nA\nα\n"),
        (r"\p{Letter}", "a\nA\nα\n日\n"),
        (r"\p{Separator}", " \n"),
    ] {
        expect(
            &format!("grep -Po '{pattern}'"),
            "aA α日\n".as_bytes(),
            0,
            expected.as_bytes(),
        );
    }
    for (property, expected) in [
        ("Number", "2"),
        ("Punctuation", "!"),
        ("Symbol", "$"),
        ("Mark", "\u{301}"),
        ("Other", "\u{378}"),
    ] {
        expect(
            &format!(r"grep -Po '\p{{{property}}}'"),
            "2!$\u{301}\u{378}\n".as_bytes(),
            0,
            format!("{expected}\n").as_bytes(),
        );
    }
    expect(
        r"grep -Po '\p{Assigned}'",
        "a\u{378}\u{e000}\n".as_bytes(),
        0,
        "a\n\u{e000}\n".as_bytes(),
    );
    expect(r"grep -Po '\p{NotAProp}'", b"a\n", 2, b"");
}

#[test]
fn pcre_script_extensions() {
    for (name, ch) in [
        ("Latin", "é"),
        ("gReEk", "α"),
        ("Cyrillic", "Ж"),
        ("Han", "日"),
        ("Hiragana", "あ"),
        ("Katakana", "ケ"),
        ("Arabic", "ش"),
        ("Hebrew", "א"),
        ("Hangul", "한"),
        ("Devanagari", "क"),
    ] {
        expect(
            &format!(r"grep -Po '\p{{{name}}}'"),
            "éαЖ日あケشא한क\n".as_bytes(),
            0,
            format!("{ch}\n").as_bytes(),
        );
    }
    expect(
        r"grep -Po '[\p{Han}]'",
        "𠀀\n".as_bytes(),
        0,
        "𠀀\n".as_bytes(),
    );
}

#[test]
fn readonly_git_queries_still_require_query_mode() {
    for (script, safe) in [
        ("git notes get-ref", true),
        ("git notes --ref=foo get-ref", true),
        ("git config --get-colorbool color.ui", true),
        ("git config --get-colorbool color.ui true", true),
        ("git config get --show-names user.name", true),
        ("git config --show-names --list", true),
        ("git notes add -m hello", false),
        ("git config --show-names user.name value", false),
        ("git config --get-colorbool color.ui true extra", false),
        ("git config --show-names --unset user.name", false),
    ] {
        for external in [false, true] {
            let out = invoke(
                external,
                false,
                &["--check=read-only", "--json"],
                script.as_bytes(),
            );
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
}
