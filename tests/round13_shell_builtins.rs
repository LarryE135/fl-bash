//! Round 13 regressions through the shell's public CLI.
use std::process::{Command, Output};

fn run(opts: &[&str], script: &str, status: i32) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
    for name in ["BASH_ENV", "SHELLOPTS", "BASHOPTS", "POSIXLY_CORRECT", "FLASH_SH_NO_INPROC",
                 "FLASH_SH_ENCODED", "FLASH_SH_APPLET"] {
        cmd.env_remove(name);
    }
    let out = cmd.env("LC_ALL", "C.UTF-8").args(["--timeout", "10"])
        .args(opts).args(["-c", script]).output().unwrap();
    assert_eq!(out.status.code(), Some(status), "{script}\n{out:?}");
    out
}

fn check(script: &str, expected: &str) {
    let out = run(&[], script, 0);
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{script}");
    assert!(out.stderr.is_empty(), "{out:?}");
}

#[test]
fn debug_in_pipeline_functions() {
    for (options, body, expected, count) in [
        ("", "f(){ echo in; };", "in", 3),
        ("set -T;", "f(){ echo in; };", "in", 5),
        ("set -T;", "g(){ echo g; }; f(){ g; };", "g", 7),
    ] {
        let script = format!("{options} trap 'echo D >&2' DEBUG; {body} f | cat; echo after");
        let out = run(&[], &script, 0);
        assert_eq!(out.stdout, format!("{expected}\nafter\n").as_bytes());
        assert_eq!(out.stderr, "D\n".repeat(count).as_bytes(), "{script}");
    }
}

#[test]
fn parent_debug_output_precedes_stage_output() {
    check("trap 'echo D' DEBUG; echo in | cat; echo after", "D\nD\nin\nD\nafter\n");
}

#[test]
fn noexec_uses_command_line_extglob() {
    let out = run(&["-O", "extglob", "-n"], "echo @(a)", 0);
    assert!(out.stdout.is_empty() && out.stderr.is_empty(), "{out:?}");
    let bad = run(&["-n"], "echo @(a)", 2);
    assert!(bad.stdout.is_empty() && !bad.stderr.is_empty(), "{bad:?}");
}

#[test]
fn declare_case_is_one_codepoint_at_a_time() {
    check(r#"declare -u x='straße'; declare -l y='İSTANBUL'; echo "$x|$y"
x='ﬀé'; y='ΟΣ'; echo "$x|$y""#, "STRAßE|istanbul\nﬀÉ|οσ\n");
}

#[test]
fn ere_backrefs_newlines_and_capture_reuse() {
    check(r#"re='(a)\1'; [[ aa =~ $re ]]; echo "$?:${BASH_REMATCH[0]}:${BASH_REMATCH[1]}"
[[ $'a\nb' =~ ^a.b$ ]]; echo "$?:${#BASH_REMATCH[@]}"
shopt -s nocasematch; [[ aA =~ $re ]]; echo "$?:${BASH_REMATCH[0]}"
[[ foobar =~ foo(ba|bar)? ]]; echo "${BASH_REMATCH[0]}:${BASH_REMATCH[1]}"
[[ x =~ $re ]]; echo "$?:${#BASH_REMATCH[@]}""#,
        "0:aa:a\n0:1\n0:aA\nfoobar:bar\n1:0\n");
}

#[test]
fn ere_shell_dialect() {
    let out = run(&[], r#"for re in '(?:ab)' '(?<x>a)' '(?i)a' 'a{' 'a{}' '[[:word:]]' '(a)\2'; do
    [[ ab =~ $re ]]; echo $?
done"#, 0);
    assert_eq!(out.stdout, "2\n".repeat(7).as_bytes());
    assert_eq!(String::from_utf8_lossy(&out.stderr).matches("invalid regular expression").count(), 7);
    check(r#"re='^\d\x\z\A$'; [[ dxzA =~ $re ]]; echo $?
re='^\d$'; [[ 7 =~ $re ]]; echo $?"#, "0\n1\n");
}

#[test]
fn ere_utf8_and_c_locale_byte_spans() {
    let out = run(&[], r#"[[ é =~ ^(.)$ ]] && echo "${BASH_REMATCH[1]}"
LC_ALL=C
[[ é =~ ^(.)$ ]]; echo $?
[[ é =~ ^(.)(.)$ ]] && printf '%s|%s\n' "${BASH_REMATCH[1]}" "${BASH_REMATCH[2]}"
s=$'\xff\xff'; re='^(.)\1$'
[[ $s =~ $re ]] && printf '%s:%s\n' "${BASH_REMATCH[0]}" "${BASH_REMATCH[1]}""#, 0);
    assert_eq!(out.stdout, b"\xc3\xa9\n1\n\xc3|\xa9\n\xff\xff:\xff\n");
    assert!(out.stderr.is_empty(), "{out:?}");
}

#[test]
fn printf_dynamic_fields_require_signed_int() {
    for (spec, n, value, expected) in [
        ("*s", "2147483648", "x", "x"),
        ("*s", "-2147483649", "x", "x"),
        ("*s", "-9223372036854775808", "x", "x"),
        (".*f", "12345678901234567890", "1.5", "1.500000"),
        (".*s", "2147483648", "abc", "abc"),
    ] {
        let script = format!(r#"printf '<%{spec}>\n' {n} {value}; echo rc=$?"#);
        let out = run(&[], &script, 0);
        assert!(out.stdout == format!("<{expected}>\nrc=1\n").as_bytes(), "{script}: {} bytes", out.stdout.len());
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(err.matches(&format!("{n}: Numerical result out of range")).count(), 1, "{err}");
    }
    check(r#"printf '<%.*s>|<%*s>\n' -2 abc -3 x"#, "<abc>|<x  >\n");
}

#[test]
fn printf_large_valid_widths_remain_bounded() {
    check(r#"printf '%999999999s' x | wc -c
printf '%*s' -2147483648 x | wc -c"#, "1048576\n1048576\n");
}

#[test]
fn printf_extended_decimal_precision() {
    check(r#"printf '%.20f\n%.30F\n%e\n%.0f\n%.21E\n' 0.1 0.1 5e-324 9007199254740993 1e4000
printf '%.0f\n' 1e300"#, concat!(
        "0.10000000000000000000\n0.100000000000000000001355252716\n",
        "5.000000e-324\n9007199254740993\n9.999999999999999999965E+3999\n",
        "1000000000000000000008997324079559193870523944273290747938260082321265646596180935755849152083750497",
        "1903503725086142748359035925561846729839130962605207486462873271356418436532940842551076060167897266",
        "52932370030551382947620994540294772781889620606179267611627097410650567187386105690089424915104006144\n"));
}

#[test]
fn printf_extended_hex_and_ties() {
    let expected = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "0xc.ccccccccccccccdp-7|0X8P-3|0x8.00p-3|0x0p+0\n"
    } else {
        "0x1.999999999999999ap-4|0X1P+0|0x1.00p+0|0x0p+0\n"
    };
    check(r#"printf '%a|%A|%.2a|%a\n' 0.1 1 0x1.0000000000000001p0 0"#, expected);
    check(r#"printf '%.0f|%.0f|%.0f|%.0f\n' 2.5 3.5 18446744073709551617 18446744073709551619
printf '%.21g|%.3G|%#.3g|%.2f|%+.1e\n' 0.1 999.9 -0 0x1p2 0.25"#,
        "2|4|18446744073709551616|18446744073709551620\n0.100000000000000000001|1E+03|-0.00|4.00|+2.5e-01\n");
}

#[test]
fn declare_print_uses_ansi_c_quoting_for_controls() {
    check(r#"x=$'a\nb'; declare -p x; x=$'a\tb'; declare -p x; x=$'a\x01b'; declare -p x
x=$'a\x1bb'; declare -p x IFS; x=hello; declare -p x
a=($'\a\b\f\r\v\177' plain); declare -p a
declare -A m; m[key]=$'a\n\'\\'; declare -p m"#, r#"declare -- x=$'a\nb'
declare -- x=$'a\tb'
declare -- x=$'a\001b'
declare -- x=$'a\Eb'
declare -- IFS=$' \t\n'
declare -- x="hello"
declare -a a=([0]=$'\a\b\f\r\v\177' [1]="plain")
declare -A m=([key]=$'a\n\'\\' )
"#);
}

#[test]
fn named_export_and_readonly_set_attributes_silently() {
    check(r#"ro=1; readonly ro; readonly -p ro; echo rc=$?
ex=1; export ex; export -p ex; echo rc=$?
a=2; b=3; readonly -p a; export -p b; declare -p a; typeset -p b
f(){ local v=ok; local -p v; }; f
set -o posix; export -p | grep '^export b='; readonly -p | grep '^readonly a='"#,
        "rc=0\nrc=0\ndeclare -r a=\"2\"\ndeclare -x b=\"3\"\ndeclare -- v=\"ok\"\nexport b=\"3\"\nreadonly a=\"2\"\n");
}
