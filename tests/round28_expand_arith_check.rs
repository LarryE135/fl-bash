//! Round 27 expansion, arithmetic, pattern and static checker regressions.
use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

fn shell(external: bool) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
    for key in [
        "FLASH_SH_NO_INPROC",
        "FLASH_SH_APPLET",
        "FLASH_SH_ENCODED",
        "FLASH_SH_EXTRA_FDS",
        "BASH_ENV",
        "BASHOPTS",
        "SHELLOPTS",
        "POSIXLY_CORRECT",
        "x",
        "a",
    ] {
        cmd.env_remove(key);
    }
    if external {
        cmd.env("FLASH_SH_NO_INPROC", "1");
    }
    cmd.env("LC_ALL", "C.UTF-8");
    cmd
}

fn both(script: &str, expected: &str) {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    for external in [false, true] {
        let dir = std::env::temp_dir().join(format!(
            "flash-r28-expand-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        // A capture regression must time out instead of hanging the test runner.
        let out = shell(external)
            .current_dir(&dir)
            .args(["--timeout", "20", "-c", script, "flash-sh"])
            .output()
            .unwrap();
        fs::remove_dir_all(&dir).unwrap();
        let context = format!("external={external} {script}\n{out:?}");
        assert_eq!(out.status.code(), Some(0), "{context}");
        assert_eq!(out.stdout, expected.as_bytes(), "{context}");
        assert!(out.stderr.is_empty(), "{context}");
    }
}

#[test]
fn b2_02_repeated_stdin_operands_outgrow_capture_pipe() {
    both(
        r#"s=$(printf ' -%.0s' {1..4200}); x=$(printf x | sha256sum $s); echo "$?:${#x}"
s=$(printf ' -%.0s' {1..8000}); x=$(printf x | md5sum $s); echo "$?:${#x}""#,
        "0:285599\n0:287999\n",
    );
}

#[test]
fn b2_03_abbreviated_wc_file_lists_outgrow_capture_pipe() {
    both(
        r#"printf -v f %0150d 0; : >"$f"; printf "$f\0%.0s" {1..2000} >names
x=$(wc -c --fi=names); echo "$?:${#x}"
x=$(wc -c --f names); echo "$?:${#x}"
x=$(wc -c --files0-from=names); echo "$?:${#x}""#,
        "0:306007\n0:306007\n0:306007\n",
    );
}

#[test]
fn b2_07_dynamic_argv0_reads_are_local_to_the_subshell() {
    both(
        r#"BASH_ARGV0=A; x=$(basename "$BASH_ARGV0"); BASH_ARGV0+=B; echo "$0:$x"
BASH_ARGV0=A; echo "$BASH_ARGV0" | wc -c; BASH_ARGV0+=B; echo "$0"
BASH_ARGV0=A; x=$(echo "$BASH_ARGV0"); BASH_ARGV0+=B; echo "$0:$x"
BASH_ARGV0=A; x=$(echo "$BASH_ARGV0" | wc -c); BASH_ARGV0+=B; echo "$0:$x"
BASH_ARGV0=A; declare -n ref=BASH_ARGV0; basename "$ref" | wc -c; BASH_ARGV0+=B; echo "$0"
BASH_ARGV0=C; : "$BASH_ARGV0"; BASH_ARGV0+=D; echo "$0""#,
        "B:A\n2\nB\nB:A\nB:2\n2\nB\nCD\n",
    );
}

#[test]
fn b2_08_negated_class_distinguishes_escaped_and_bare_close() {
    both(
        r#"x='a]'; echo "${x//[!\]]/X}"
x='a]b'; p='[!\]]'; echo "${x//[!\]]/X}:${x//[^\]]/Y}:${x//$p/Z}:${x//[!]]/X}"
echo "${x/#[!\]]/L}:${x/%[!\]]/R}:${x#[!\]]}""#,
        "X]\nX]X:Y]Y:Z]Z:a]b\nL]b:a]R:]b\n",
    );
}

#[test]
fn b2_09_raw_bytes_do_not_belong_to_unicode_classes() {
    both(
        r#"LC_ALL=C.UTF-8; [[ $'\xff' == [[:punct:]] ]]; echo $?
c=$'\xff'; [[ ${c//[[:punct:]]/X} == X ]]; echo $?
for c in $'\x80' $'\xff' $'\xfe'; do
    [[ $c != [[:punct:]] && $c != [[:graph:]] && $c != [[:print:]] ]] || exit 1
    [[ ${c//[[:punct:]]/X} == "$c" ]] || exit 2
done
[[ — == [[:punct:]] && ٢ != [[:punct:]] ]] || exit 3
LC_ALL=C; [[ $'\xff' != [[:punct:]] && '!' == [[:punct:]] ]]"#,
        "1\n1\n",
    );
}

#[test]
fn b2_26_declaration_quoting_respects_locale_with_custom_ifs() {
    both(
        r#"LC_ALL=C; x=é; IFS=:; echo "${x@A}"
a=(é); set -- é; echo "${a[0]@A}|${@@A}|${x@Q}"
export x; echo "${x@A}"
LC_ALL=C.UTF-8; echo "${x@A}|${a[0]@A}""#,
        r#"x=$'\303\251'
declare -a a=$'\303\251'|set -- $'\303\251'|$'\303\251'
declare -x x=$'\303\251'
declare -x x='é'|declare -a a='é'
"#,
    );
}

#[test]
fn b2_27_invalid_bytes_do_not_change_neighboring_utf8_quoting() {
    both(
        r#"LC_ALL=C.UTF-8; x=$'\xffé'; echo "${x@Q}"
x=$'中\xffé\n\x80!'; echo "${x@A}"; printf '%q\n' "$x"
a=("$x"); echo "${a[@]@A}"
LC_ALL=C; x=$'\xffé'; echo "${x@Q}""#,
        r#"$'\377é'
x=$'中\377é\n\200!'
$'中\377é\n\200!'
declare -a a=([0]=$'中\377é\n\200!')
$'\377\303\251'
"#,
    );
    // An escaped literal in the raw-byte range must stay literal.
    let literal = "\u{10ff80}";
    both(
        &format!(r#"x=$'\xff{literal}é'; echo "${{x@Q}}""#),
        &format!("$'\\377{literal}é'\n"),
    );
}

#[test]
fn b2_28_completed_operands_survive_nested_syntax_errors() {
    both(
        r#"i=0 j=0; ((i++ + (j++ + ))) 2>/dev/null; echo "$?:$i:$j"
i=0 j=0; (((i=1)+(j=2)+)) 2>/dev/null; echo "$?:$i:$j"
i=0; ((i++ 2)) 2>/dev/null; echo "$?:$i"
i=0 j=0; let 'i++ + (j++ + )' 2>/dev/null; echo "$?:$i:$j"
i=0 j=0; [[ 'i++ + (j++ + )' -eq 1 ]] 2>/dev/null; echo "$?:$i:$j"
i=0 j=0; ((i++ + * (j=9))) 2>/dev/null; echo "$?:$i:$j"
i=0 j=0; ((i++ + 1/0 + (j++ + ))) 2>/dev/null; echo "$?:$i:$j"
i=0 j=0; ((i++ && (j++ + ))) 2>/dev/null; echo "$?:$i:$j"
i=0 j=0; ((1 || (i++ + (j++ + )))) 2>/dev/null; echo "$?:$i:$j""#,
        "1:1:1\n1:1:2\n1:1\n1:1:1\n1:1:1\n1:1:0\n1:1:0\n1:1:0\n1:0:0\n",
    );
}

#[test]
fn b2_29_ternary_commas_preserve_only_selected_side_effects() {
    both(
        r#"i=0 j=0; ((1 ? i++, j++ : 1+)) 2>/dev/null; echo "$?:$i:$j"
i=0 j=0; ((0 ? i++, 1 : j++ +)) 2>/dev/null; echo "$?:$i:$j"
i=0 j=0; ((0 ? i++, j++ + : 1)) 2>/dev/null; echo "$?:$i:$j"
i=0 j=0; ((1 ? i++, (0 ? i++ : j++ + ) : 1)) 2>/dev/null; echo "$?:$i:$j"
i=0 j=0; ((++i ? j++, j++ : 2+)) 2>/dev/null; echo "$?:$i:$j"
i=0 j=0; ((a[i++]=1 ? j++, j++ : 1+)) 2>/dev/null; echo "$?:$i:$j:${#a[@]}""#,
        "1:1:1\n1:0:1\n1:0:0\n1:1:1\n1:1:2\n1:0:2:0\n",
    );
}

fn report(script: &str, external: bool, mode: u8, standby: bool) -> (i32, String) {
    let mut command = shell(external);
    let mut request = Vec::new();
    if standby {
        command.arg("--standby");
        request.extend_from_slice(b"FSC1");
        request.push(mode);
        request.extend_from_slice(&(script.len() as u32).to_le_bytes());
    } else if mode == 0 {
        command.args(["--check=read-only", "--json"]);
    } else {
        command.arg("--inspect");
    }
    request.extend_from_slice(script.as_bytes());
    let mut child = command
        .current_dir(std::env::temp_dir())
        .env("BASH_ENV", "hook.sh")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&request).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.stderr.is_empty(), "{script:?}: {out:?}");
    let json = String::from_utf8(out.stdout).unwrap();
    let body = if standby {
        json.strip_prefix("FSHR")
            .expect("standby ready header")
            .to_owned()
    } else {
        json
    };
    (out.status.code().unwrap(), body)
}

// Compare both front ends, dispatch modes and verdict modes byte for byte.
fn reports(script: &str, safe: bool) -> String {
    let mut inspect = String::new();
    for external in [false, true] {
        for mode in [0, 1] {
            let cli = report(script, external, mode, false);
            assert_eq!(cli, report(script, external, mode, true), "{script:?}");
            assert_eq!(
                cli.0,
                i32::from(!safe && mode == 0),
                "{script:?}: {}",
                cli.1
            );
            let body = if mode == 0 {
                assert!(cli.1.starts_with(r#"{"mode":"read-only","#), "{}", cli.1);
                cli.1
                    .replacen(r#""mode":"read-only""#, r#""mode":"inspect""#, 1)
            } else {
                cli.1
            };
            if inspect.is_empty() {
                inspect = body;
            } else {
                assert_eq!(
                    body, inspect,
                    "{script:?}, external={external}, mode={mode}"
                );
            }
        }
    }
    let verdict = if safe { "read-only" } else { "denied" };
    assert!(
        inspect.starts_with(&format!(
            r#"{{"mode":"inspect","verdict":"{verdict}","safe":{safe},"reasons":["#
        )),
        "{inspect}"
    );
    inspect
}

#[test]
fn b1_c01_find_consumes_one_literal_predicate_value() {
    let script = r#"find . -name '-L' -print
find . -name '-delete' -name '-exec' -name '-ok' -type f -name '-exec*'
find -- . -iname '-H' -path '-execdir' -ipath '-okdir' -lname '-fprint' -ilname '-fls'
find . -wholename '-follow' -iwholename '-delete' -regex '-exec' -iregex '-H'
find . -samefile '-L' -newer '-delete' -newermm '-ok' -printf '-fprint0'"#;
    let json = reports(script, true);
    assert!(json.ends_with(concat!(
        r#""reasons":[],"commands":["find"],"features":[],"redirs":[],"dynamic":false,"syntax_error":null}"#,
        "\n"
    )), "{json}");
}

#[test]
fn b1_c01_real_find_options_and_actions_remain_denied() {
    let script = r#"find -L . -name '-L' -print
find -H . -name '-H' -print
find . -name '-name' -delete
find . -name '-delete' -exec echo {} \;
find -- . -name '-exec' -execdir echo {} \;
find . -iname '-ok' -ok echo {} \;
find . -name '-okdir' -okdir echo {} \;
find . -path '-fprint' -fprint out
find . -name '-fprint0' -fprint0 out
find . -printf '-fprintf' -fprintf out '%p'
find . -regex '-fls' -fls out
find . -name '-follow' -follow"#;
    let json = reports(script, false);
    for opt in ["-L", "-H", "-follow"] {
        assert!(json.contains(&format!("find option '{opt}'")), "{json}");
    }
    for action in [
        "-delete", "-exec", "-execdir", "-ok", "-okdir", "-fprint", "-fprint0", "-fprintf", "-fls",
    ] {
        assert!(json.contains(&format!("find action '{action}'")), "{json}");
    }
    reports("find . -name -exec* -print", false);
    reports(r#"find . -name "$pat" -print"#, false);
}

#[test]
fn b1_c02_redirection_targets_round_trip_literal_unicode() {
    let all = ('\u{10ff7f}'..='\u{10ffff}').collect::<String>();
    for target in ["\u{10ff80}", &all] {
        let json = reports(&format!("cat < '{target}'"), true);
        assert!(json.ends_with(&format!(
            concat!(
                r#""reasons":[],"commands":["cat"],"features":[],"redirs":[{{"op":"<","target":"{}","dynamic":false}}],"dynamic":false,"syntax_error":null}}"#,
                "\n"
            ), target
        )), "{json}");
    }
}
