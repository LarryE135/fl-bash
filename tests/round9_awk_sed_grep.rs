//! GNU awk, sed and grep compatibility checks for streaming and fallback paths.
use std::io::Write;
use std::process::{Command, Stdio};

fn run(script: &str, input: &[u8], code: i32, expected: &[u8]) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_flash-sh"))
        .args(["-c", script])
        .env("LC_ALL", "C.UTF-8")
        .env_remove("FLASH_SH_NO_INPROC")
        .env_remove("FLASH_SH_APPLET")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Err(err) = child.stdin.take().unwrap().write_all(input) {
        assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe, "{script}: {err}");
    }
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(code), "{script}: {out:?}");
    assert_eq!(out.stdout, expected, "{script}: {out:?}");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn ok(script: &str, input: &[u8], expected: &[u8]) {
    let err = run(script, input, 0, expected);
    assert!(err.is_empty(), "{script}: {err}");
}

fn misses(script: &str, input: &[u8]) {
    let err = run(script, input, 1, b"");
    assert!(err.is_empty(), "{script}: {err}");
}

#[test]
fn gensub_escaped_unicode_in_all_replacement_paths() {
    ok(
        r#"awk 'BEGIN {
        print gensub(/a/, "\\é!", 1, "a")
        print gensub(/x([0-9]+)y/, "\\中\\1", 1, "x42y")
        print gensub(/(a|aa)/, "\\🙂\\1", 1, "aa")
    }'"#,
        b"",
        "é!\n中42\n🙂aa\n".as_bytes(),
    );
}

#[test]
fn begin_pipes_are_drained_for_streaming_rules() {
    for (rule, expected) in [
        (r#"{gsub(/a/,"b"); print}"#, "b x\nb x\n"),
        ("{print $1}", "a\na\n"),
        ("!seen[$0]++", "a x\n"),
        ("NR==FNR{a[$1]=$2; next} $1 in a{print $1,a[$1]}", "a x\n"),
    ] {
        let files = if rule.starts_with("NR") {
            " <(echo 'a x') <(echo a)"
        } else {
            ""
        };
        let script = format!(r#"awk 'BEGIN{{print "HDR" | "cat"}} {rule}'{files}"#);
        ok(
            &script,
            b"a x\na x\n",
            format!("HDR\n{expected}").as_bytes(),
        );
    }
}

#[test]
fn mixed_utf8_and_invalid_bytes_keep_unicode_case_mapping() {
    ok(
        "awk '{print toupper($0)}'",
        b"\xff\ncaf\xc3\xa9\n",
        b"\xff\nCAF\xc3\x89\n",
    );
    ok(
        "awk '{print tolower($0)}'",
        b"\xc3\x89\xffA\n",
        b"\xc3\xa9\xffa\n",
    );
}

#[test]
fn awk_rejects_scalar_array_conflicts() {
    for program in [
        r#"BEGIN{a[1]=1; getline a < "/dev/stdin"}"#,
        r#"BEGIN{a[1]=1; a=sprintf("%s","x")}"#,
        r#"BEGIN{a[1]=1; a=gensub(/a/,"X",1,"a")}"#,
        r#"BEGIN{a[1]=1; b[1]=2; for(a in b) print a}"#,
        r#"BEGIN{a[1]=1} {a=split($0,b,","); print a}"#,
        r#"BEGIN{a=1} {split($0,a,","); print a[1]}"#,
    ] {
        let err = run(&format!("awk '{program}'"), b"x,y\n", 2, b"");
        assert!(
            err.contains(if program.contains("a=1") {
                "as an array"
            } else {
                "in a scalar context"
            }),
            "{program}: {err}"
        );
    }
}

#[test]
fn awk_keys_are_strings_and_builtin_sorts_honor_ignorecase() {
    ok(
        r#"awk 'BEGIN {
        a["10"]=1; b["010"]=1
        for(k in a) for(j in b) print typeof(k), (k==j)
        IGNORECASE=1
        x[1]="B"; x[2]="a"; x[3]="C"; asort(x); print x[1],x[2],x[3]
        y["B"]="ä"; y["a"]="Å"; y["C"]="z"; asorti(y,z); print z[1],z[2],z[3]
        PROCINFO["sorted_in"]="@ind_str_desc"; for(k in y) printf "%s",k
        print ""
        PROCINFO["sorted_in"]="@val_str_asc"; for(k in y) printf "%s",k
    }'"#,
        b"",
        b"string 0\na B C\na B C\nCBa\nCBa",
    );
}

#[test]
fn awk_paragraph_separators_and_trailing_fieldwidths() {
    for (fs, input) in [("::", "a::b\nc::d\n\n"), ("[,;]", "a,b\nc;d\n\n")] {
        ok(
            &format!(r#"awk 'BEGIN{{RS="";FS="{fs}"}} {{print NF,$2}}'"#),
            input.as_bytes(),
            b"3 b\nc\n",
        );
    }
    ok(
        r#"awk 'BEGIN{RS="";FS=","} {print NF,$2}'"#,
        b"a,b\nc,d\n\n",
        b"4 b\n",
    );
    ok(
        r#"awk 'BEGIN{FIELDWIDTHS="2 3:*"} {print NF,"<"$2">"}'"#,
        "ab123\né中123\nab1234\n".as_bytes(),
        b"2 <>\n2 <>\n2 <4>\n",
    );
}

#[test]
fn awk_formats_numbers_with_convfmt_and_preserves_nonfinite_signs() {
    ok(
        r#"awk 'BEGIN {
        CONVFMT="%.2f"; x=1.2345; f="%s"; v=sprintf("%s",x)
        printf "%s|%s|%s|%s|%8s\n", x,v,sprintf("%s",x),sprintf(f,x),x
        print sprintf("%d|%x|%u",1e309,-1e309,sqrt(-1))
    }'"#,
        b"",
        b"1.23|1.23|1.23|1.23|    1.23\n+inf|-inf|-nan\n",
    );
    ok(
        r#"awk '{printf "%d|%u|%x\n",$1,$1,$1}'"#,
        b"1e309\n",
        b"+inf|+inf|+inf\n",
    );
}

#[test]
fn awk_v_assignments_and_io_builtins() {
    for arg in ["NF=-1", "123=4", "x-y=3", "=3"] {
        for prefix in ["", "printf x | "] {
            let err = run(
                &format!("{prefix}awk -v {arg} 'BEGIN{{print 1}}'"),
                b"",
                2,
                b"",
            );
            assert!(
                err.contains(if arg == "NF=-1" {
                    "NF set to negative value"
                } else {
                    "invalid variable name"
                }),
                "{arg}: {err}"
            );
        }
    }
    ok(
        r#"awk 'BEGIN{print fflush(),fflush(""),fflush("missing"),strftime("%Z",0,1)}'"#,
        b"",
        b"0 0 -1 GMT\n",
    );
}

#[test]
fn awk_distinguishes_escaped_sentinels_from_raw_bytes() {
    let mut input = "\u{10ff80}Z\n\u{10ff80}".as_bytes().to_vec();
    input.extend_from_slice(b"\x80\n");
    for op in ["sub", "gsub"] {
        let script = format!(
            r#"awk '{{n="\x80"; print index($0,"\x80"),index($0,n),index($0,"Z"); print {op}(/\x80/,"X"),$0}}'"#
        );
        ok(
            &script,
            &input,
            "0 0 2\n0 \u{10ff80}Z\n2 2 0\n1 \u{10ff80}X\n".as_bytes(),
        );
    }
}

#[test]
fn grep_reads_extra_descriptors() {
    ok("exec 3<<<'abc'; grep b /dev/fd/3", b"other\n", b"abc\n");
    ok(
        "exec 3<<<'abc'; grep -f /dev/fd/3",
        b"abc\nother\n",
        b"abc\n",
    );
}

#[test]
fn directional_word_assertions_in_regex_and_backreference_engines() {
    for pat in [r"foo\<", r"\>foo", r"(o)\1\<", r"\>(o)\1"] {
        misses(&format!("grep -E '{pat}'"), b"foo oo\n");
        ok(&format!("sed -E 's/{pat}/X/g'"), b"foo oo\n", b"foo oo\n");
    }
    ok(r"grep -E '\<(o)\1\>'", b"foo\noo\n", b"oo\n");
    ok(r"sed -E 's/\<[[:alpha:]]+\>/X/g'", b"foo bar\n", b"X X\n");
    ok(
        r"awk '/foo\</ || /\>foo/{print 0} /\<foo\>/{print 1}'",
        b"foo\n",
        b"1\n",
    );
}

#[test]
fn buffer_anchors_are_independent_of_line_boundaries() {
    ok(r"grep -zE '\`a'", b"a\nx\0x\na\0", b"a\nx\0");
    ok(r#"grep -zE "a\'""#, b"a\nx\0x\na\0", b"x\na\0");
    ok(r"sed -E 'N;s/\`(a)\1/X/gM'", b"aa\naa\n", b"X\naa\n");
    ok(r#"sed -E "N;s/(a)\1\'/X/gM""#, b"aa\naa\n", b"aa\nX\n");
    ok(
        r#"awk 'BEGIN{s="a\nb";sub(/\`a/,"X",s);print s}'"#,
        b"",
        b"X\nb\n",
    );
}

#[test]
fn posix_bracket_backslashes_and_intervals() {
    ok(r"grep -E '([a\b])\1'", b"\\\\\n", b"\\\\\n");
    ok(r"sed -E 's/([a\b])\1/X/'", b"\\\\\n", b"X\n");
    ok(r"sed -E 's/(a)\1{,2}/X/'", b"aaa\n", b"X\n");
    ok(r"grep -Eo '(a)\1{,2}'", b"aaa\n", b"aaa\n");
    for (script, code) in [
        (r"grep 'a\{2'", 2),
        (r"sed 's/a\{2/X/'", 1),
        (r"grep -E '(a)\1{3,1}'", 2),
        (r"sed -E 's/(a)\1{3,1}/X/'", 1),
    ] {
        assert!(!run(script, b"aa\n", code, b"").is_empty());
    }
}

#[test]
fn grep_does_not_cross_record_separators() {
    for opts in ["-P", "-Po"] {
        misses(&format!(r"grep {opts} 'a[\t-\r]b'"), b"a\nb\n");
    }
    ok(r"grep -P 'a[\t-\r]b'", b"a\tb\n", b"a\tb\n");
}

#[test]
fn possessive_quantifiers_commit_only_their_own_alternatives() {
    for pat in ["a++a", "a*+a", "aa?+a", "a{1,2}+a", "(?>a+)a"] {
        misses(&format!("grep -P '{pat}'"), b"aa\n");
    }
    misses("grep -P '(?>a|ab)c'", b"abc\n");
    ok("grep -P '(?>a+)b'", b"aab\n", b"aab\n");
    ok("grep -P '^(?:a++a|aa)$'", b"aa\n", b"aa\n");
    ok(r"grep -P '^(?>a(b))\1$'", b"abb\n", b"abb\n");
}

#[test]
fn grep_zero_data_respects_pcre_dotall() {
    for pat in ["a.b", "a.b(?=c)"] {
        misses(&format!("grep -Pz '{pat}'"), b"a\nbc\0");
        ok(&format!("grep -Pz '(?s){pat}'"), b"a\nbc\0", b"a\nbc\0");
    }
    ok("grep -zE 'a.b'", b"a\nb\0", b"a\nb\0");
}

#[test]
fn grep_pcre_ascii_sets_keep_utf8_units() {
    for (pat, input, expected) in [
        (r"\w+", "café_1\n", "caf\n_1\n"),
        (r"\d+", "123١٢\n", "123\n"),
        (r"\S+", "a\u{a0}b c\n", "a\u{a0}b\nc\n"),
        (r"\s+", "a\u{a0}b\tc\n", "\t\n"),
        (r"\W", "aé\n", "é\n"),
        (r"\D", "1١\n", "١\n"),
        (r"a\K.", "aé\n", "é\n"),
        (r"a\K\w+", "abé\n", "b\n"),
    ] {
        ok(
            &format!("grep -Po '{pat}'"),
            input.as_bytes(),
            expected.as_bytes(),
        );
    }
}

#[test]
fn sed_print_execute_order_posix_eof_and_nul_append() {
    ok("sed -n 's/.*/echo RAN_&/pe'", b"x\n", b"echo RAN_x\n");
    ok("sed -n 's/.*/echo RAN_&/ep'", b"x\n", b"RAN_x\n");
    ok("sed --posix N", b"x\n", b"");
    ok("printf 'x\\n' | sed --posix N", b"", b"");
    ok("sed N", b"x\n", b"x\n");
    ok(
        "sed -z '1i\\PRE\n2a\\POST\n3c\\CHG'",
        b"1\02\03\0",
        b"PRE\01\02\0POST\nCHG\0",
    );
}
