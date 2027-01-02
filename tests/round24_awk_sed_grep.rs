//! R23-B2 GNU awk, sed and grep compatibility, with and without in-process dispatch.
use std::io::{ErrorKind, Write};
use std::process::{Command, Stdio};

const UTF8: &str = "C.UTF-8";

#[track_caller]
fn check(locale: &str, script: &str, input: &[u8], status: i32, stdout: &[u8], stderr: &[u8]) {
    for external in [false, true] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
        for key in [
            "FLASH_SH_APPLET",
            "FLASH_SH_ENCODED",
            "FLASH_SH_EXTRA_FDS",
            "FLASH_SH_NO_INPROC",
            "BASH_ENV",
            "POSIXLY_CORRECT",
            "GREP_COLORS",
            "LC_ALL",
            "LC_CTYPE",
            "LANG",
        ] {
            cmd.env_remove(key);
        }
        if !locale.is_empty() {
            cmd.env("LC_ALL", locale);
        }
        if external {
            cmd.env("FLASH_SH_NO_INPROC", "1");
        }
        let mut child = cmd
            .args(["-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Err(err) = child.stdin.take().unwrap().write_all(input) {
            assert_eq!(err.kind(), ErrorKind::BrokenPipe, "{script} {err}");
        }
        let out = child.wait_with_output().unwrap();
        let ctx = format!("{script} locale={locale:?} external={external} {out:?}");
        assert_eq!(out.status.code(), Some(status), "{ctx}");
        assert_eq!(out.stdout, stdout, "{ctx}");
        assert_eq!(out.stderr, stderr, "{ctx}");
    }
}

#[track_caller]
fn ok(locale: &str, script: &str, input: &[u8], stdout: &[u8]) {
    check(locale, script, input, 0, stdout, b"");
}

#[test]
fn awk_numeric_prefixes_survive_invalid_suffixes() {
    // R23-B2-01
    ok(
        "C",
        r"printf '9\377\n' | awk '{s+=$1}END{print s}'",
        b"",
        b"9\n",
    );
    for script in [
        r#"awk '{s[$1]+=$2}END{print s["k"]}'"#,
        "awk '{print $2+0}'",
        r#"awk '{printf "%d\n",$2}'"#,
        "awk '0{} {print $2+0}'",
    ] {
        ok("C", script, b"k -1.25e2\xff\n", b"-125\n");
    }
}

#[test]
fn awk_literal_and_raw_group_keys_and_values() {
    // R23-B2-02
    let keys = b"\xf4\x8f\xbe\x80\n\x80\n";
    ok("C", "awk '{a[$1]++}END{print length(a)}'", keys, b"2\n");
    ok(UTF8, "awk '{a[$1]++}END{print length(a)}'", keys, b"2\n");
    ok(
        "C",
        r#"awk '{if(!($1 in m)||$2>m[$1])m[$1]=$2} END{print m["k"]}'"#,
        b"k \xf4\x8f\xbd\xbf\xf4\x8f\xbe\x80\n",
        b"\xf4\x8f\xbd\xbf\xf4\x8f\xbe\x80\n",
    );
}

#[test]
fn grep_binary_counts_use_nul_and_lf_boundaries() {
    // R23-B2-03
    ok(UTF8, r"printf 'x\000x\n' | grep -c x", b"", b"2\n");
    ok(UTF8, "grep -Foc x", b"xx\0x\nx\0", b"3\n");
    ok(
        UTF8,
        "grep --line-buffered -cm2 '^x$'",
        b"x\0x\0x\n",
        b"2\n",
    );
    ok(UTF8, "grep -vc x", b"x\0\0y\0", b"2\n");
    ok(UTF8, "grep -vcm2 x", b"\0y\0x\0\n", b"2\n");
    check(UTF8, "grep -vc x", b"x\0x\0", 1, b"0\n", b"");
    ok(UTF8, "grep -c '^x$'", b"x\r\0x\n", b"1\n");
    ok(UTF8, "grep -ac x", b"x\0x\n", b"1\n");
}

#[test]
fn sed_multiline_preserves_lf() {
    // R23-B2-04
    ok(UTF8, "sed 'N;s/./X/gM'", b"a\nb\n", b"X\nX\n");
    ok(UTF8, "sed -u 'N;s/[^-a]/X/gM'", b"a-\nb\n", b"a-\nX\n");
    ok(UTF8, "sed 'N;s/./X/g'", b"a\nb\n", b"XXX\n");
    ok(
        UTF8,
        r"sed -E 'N;N;s/([^a])\1/X/gM'",
        b"a\n\n\n",
        b"a\n\n\n",
    );
    ok(UTF8, r"sed 'N;s/\n/:/M'", b"a\nb\n", b"a:b\n");
}

#[test]
fn sed_nul_multiline_addresses_and_substitutions() {
    // R23-B2-05. Reuse the same script with different separators.
    ok(
        UTF8,
        r"printf 'a\nb\000' | sed -z 's/^/X/gM'; printf 'a\nb\n' | sed 's/^/X/gM'",
        b"",
        b"Xa\nb\0Xa\nXb\n",
    );
    ok(
        UTF8,
        "sed -z 'N;s/^/X/gM;s/$/Y/gM'",
        b"a\nb\0c\0",
        b"Xa\nbY\0XcY\0",
    );
    ok(UTF8, "sed -z 'N;s/./X/gM'", b"a\nb\0c\0", b"X\nX\0X\0");
    ok(UTF8, "sed -zn 'N;/^b/Mp'", b"a\0b\0", b"a\0b\0");
    ok(UTF8, r"sed -zE 'N;s/^(.)\1$/X/gM'", b"aa\0bb\0", b"X\0X\0");
}

#[test]
fn sed_alternation_keeps_first_capture_only_on_ties() {
    // R23-B2-06
    ok(
        UTF8,
        r"sed -E 's/(a|aa)(a?)/\1:\2/'",
        b"aa\naaa\n",
        b"a:a\naa:a\n",
    );
    ok(UTF8, r"sed -E 's/(a|aa)/<\1>/g'", b"aa\n", b"<aa>\n");
    ok(UTF8, r"sed -E 's/(a|ab)(b?)/\1:\2/'", b"ab\n", b"a:b\n");
}

#[test]
fn awk_widths_count_a_field_when_skip_consumes_input() {
    // R23-B2-07
    let script = r#"awk 'BEGIN{FIELDWIDTHS="1:1 2:1"}{print NF,"<"$1"><"$2">"}'"#;
    ok(
        UTF8,
        script,
        b"a\n\xc3\xa9\nabcd\n\n",
        b"1 <><>\n1 <><>\n2 <b><>\n0 <><>\n",
    );
    ok("C", script, b"a\n", b"1 <><>\n");
}

#[test]
fn awk_failed_substitutions_materialize_missing_targets() {
    // R23-B2-08
    ok(UTF8, r#"awk '{sub(/z/,"x",$2); print NF}'"#, b"a\n", b"2\n");
    ok(
        UTF8,
        r#"awk '{i=4;print gsub(/z+/,"x",$(i++)),i,NF,"["$0"]",typeof($4);sub(/^/,"x",$4);print $0}'"#,
        b"a\n",
        b"0 5 4 [a] unassigned\na   x\n",
    );
}

#[test]
fn awk_symtab_reads_globals_and_computed_specials() {
    // R23-B2-09
    ok(UTF8, r#"awk 'BEGIN{x=7;print SYMTAB["x"]}'"#, b"", b"7\n");
    ok(
        UTF8,
        r#"awk 'function f(x){return SYMTAB["x"]+1} BEGIN{x=7;a[1]=1;print f(2),SYMTAB["a"][1]} {k="NF";print SYMTAB[k],SYMTAB["NR"]}'"#,
        b"x y\n",
        b"8 1\n2 1\n",
    );
    ok(
        UTF8,
        r#"awk '{s+=$2} END{print SYMTAB["NF"],SYMTAB["s"]}'"#,
        b"x 1\n",
        b"2 1\n",
    );
}

#[test]
fn sed_dot_skips_bad_bytes_without_splitting_utf8() {
    // R23-B2-10
    for script in ["sed s/./X/g", "sed -u s/./X/g", "sed 's/./X/g;:x'"] {
        ok(UTF8, script, b"\xff\xc3\xa9\n", b"\xffX\n");
    }
    ok("C", "sed s/./X/g", b"\xff\xc3\xa9\n", b"XXX\n");
}

#[test]
fn grep_text_offsets_skip_malformed_units() {
    // R23-B2-11
    ok(UTF8, "grep -aob .", b"\xff\xc3\xa9\n", b"1:\xc3\xa9\n");
    ok(
        UTF8,
        "grep --line-buffered -aEob '[^x]'",
        b"\xff\xc3\xa9\xfea\n",
        b"1:\xc3\xa9\n4:a\n",
    );
    ok(UTF8, "grep -aPob .", b"\xff\xc3\xa9\n", b"1:\xc3\xa9\n");
    ok(
        "C",
        "grep -aob .",
        b"\xff\xc3\xa9\n",
        b"0:\xff\n1:\xc3\n2:\xa9\n",
    );
    ok(
        UTF8,
        "grep -aibow hit",
        b"\xffhit\x84\nx \xe9\nhit\n\x80x\n",
        b"1:hit\n10:hit\n",
    );
    for script in ["grep -aEobw 'foo.?'", "grep -aEobw 'foo.?|qux'"] {
        ok(
            UTF8,
            script,
            b"foo!\xc3\xa9\n\xfffoo!\xc3\xa9 foo\x84\n",
            b"0:foo\n8:foo\n15:foo\n",
        );
    }
    ok(
        UTF8,
        "grep -aEobw 'h.t|!'",
        b"\xffhit\x84!\n",
        b"1:hit\n5:!\n",
    );
    check(UTF8, "grep -Iq hit", b"hit\n\xc3", 1, b"", b"");
}

#[test]
fn awk_copied_missing_field_keeps_its_type() {
    // R23-B2-12
    ok(
        UTF8,
        r#"awk -F, '{v=$2;a[$1]=$2;print typeof(v),typeof(a[$1]),(v==0);$2="";print typeof($2)}'"#,
        b"a\nb,\n",
        b"unassigned unassigned 0\nstring\nstring string 0\nstring\n",
    );
    ok(
        UTF8,
        "awk '{if(NR==1||$2<m)m=$2} END{print typeof(m)}'",
        b"x 5\nx\n",
        b"unassigned\n",
    );
    ok(
        UTF8,
        r#"awk '{if(!($1 in m)||$2<m[$1])m[$1]=$2} END{print typeof(m["x"])}'"#,
        b"x 5\nx\n",
        b"unassigned\n",
    );
}

#[test]
fn awk_close_sets_errno_on_unopened_stream() {
    // R23-B2-13
    ok(
        UTF8,
        r#"awk 'BEGIN{print close("x"),ERRNO}'"#,
        b"",
        b"-1 close of redirection that was never opened\n",
    );
}

#[test]
fn awk_complement_keeps_exactly_representable_high_bits() {
    // R23-B2-14
    ok(UTF8, r#"awk 'BEGIN{for(i=0;i<=15;i=i*2+1)printf "%.0f\n",compl(i)}'"#, b"",
        b"9007199254740991\n18014398509481982\n36028797018963964\n72057594037927928\n144115188075855856\n");
}

#[test]
fn awk_c_locale_string_orders_compare_original_bytes() {
    // R23-B2-15
    ok(
        "C",
        r#"awk '{a[$1]=$1} END{
        PROCINFO["sorted_in"]="@ind_str_asc";for(k in a)print k
        PROCINFO["sorted_in"]="@val_str_desc";for(k in a)print a[k]
        asorti(a,b,"@ind_str_desc");print b[1],b[2]
        asort(a,c,"@val_str_asc");print c[1],c[2]
    }'"#,
        b"\x80\n\xc3\xa9\n",
        b"\x80\n\xc3\xa9\n\xc3\xa9\n\x80\n\xc3\xa9 \x80\n\x80 \xc3\xa9\n",
    );
}

#[test]
fn sed_global_empty_matches_follow_regex_character_boundaries() {
    // R23-B2-16
    for script in [
        "sed 's/[0-9]*/-/g'",
        "sed -u 's/[[:digit:]]*/-/g;:x'",
        "sed 's/x*/-/gi'",
    ] {
        ok(UTF8, script, b"\xc3\xa9\n", b"-\xc3\xa9-\n");
        ok("C", script, b"\xc3\xa9\n", b"-\xc3-\xa9-\n");
    }
    for locale in ["C", UTF8] {
        for script in [
            "sed 's/x*/-/g'",
            "sed -u 's/x*/-/g;:x'",
            r"sed -E 's/(x*)/-\1/g'",
        ] {
            ok(locale, script, b"\xc3\xa9\n", b"-\xc3-\xa9-\n");
        }
    }
}

#[test]
fn awk_locale_case_mapping_preserves_locked_unicode_expansion() {
    // R23-B2-17 is intentionally deferred under UTF-8 locales to preserve locked
    // tests/compat_regressions.rs (`length(toupper("ß")) == 2`, including Linux LANG=C.UTF-8).
    // C locale remains byte-safe ASCII-only, and UTF-8 / implicit locales stay consistent
    // across fast-path and general execution modes.
    let script = "awk '{print toupper($0)}'";
    ok("C", script, b"\xc3\x9fa\n", b"\xc3\x9fA\n");
    ok(UTF8, script, b"\xc3\x9f\n", b"SS\n");
    ok("", script, b"\xc3\x9f\n", b"SS\n");
    let lengths = "awk '{print length(toupper($1)),length(tolower($2))}'";
    ok(UTF8, lengths, b"\xc3\x9f \xc4\xb0\n", b"2 2\n");
    ok("", lengths, b"\xc3\x9f \xc4\xb0\n", b"2 2\n");
}

#[test]
fn sed_replacement_case_maps_each_character_once() {
    // R23-B2-18
    for script in [r"sed 's/./\u&/g'", r"sed -u 's/.*/\U&/'"] {
        ok(UTF8, script, b"\xc3\x9fa\n", b"\xc3\x9fA\n");
    }
    for script in [r"sed 's/./\l&/g'", r"sed -u 's/.*/\L&/'"] {
        ok(UTF8, script, b"\xc4\xb0A\n", b"ia\n");
    }
}

#[test]
fn awk_alias_warning_is_once_and_only_for_two_argument_sorts() {
    // R23-B2-19
    let warning = b"awk: cmd. line:1: warning: asort/asorti: using the same array as source and destination without a third argument is silly.\n";
    for script in [
        "awk 'BEGIN{a[1]=1;print asort(a,a)}'",
        "awk 'BEGIN{a[1]=1;print asorti(a,a)}'",
        "awk 'function f(a,b){return asort(a,b)} BEGIN{a[1]=1;print f(a,a);asorti(a,a)}'",
    ] {
        check(UTF8, script, b"", 0, b"1\n", warning);
    }
    ok(
        UTF8,
        r#"awk 'BEGIN{a[1]=1;print asort(a),asort(a,b),asorti(a,a,"@ind_str_asc")}'"#,
        b"",
        b"1 1 1\n",
    );
}
