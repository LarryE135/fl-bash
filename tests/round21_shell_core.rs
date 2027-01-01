//! Round 21 regressions checked against Bash 5.2 and 5.3.
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Work(PathBuf);

impl Work {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "flash-r21-shell-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn shell(&self) -> Command {
        // Cross-built tests may run with a different path to the executable.
        let mut cmd = Command::new(
            std::env::var_os("R21_FLASH_SH")
                .unwrap_or_else(|| env!("CARGO_BIN_EXE_flash-sh").into()),
        );
        cmd.current_dir(&self.0)
            .env("LC_ALL", "C.UTF-8")
            .env("LANG", "C.UTF-8");
        for key in [
            "BASH_ENV",
            "BASHOPTS",
            "SHELLOPTS",
            "POSIXLY_CORRECT",
            "FLASH_SH_ENCODED",
            "FLASH_SH_APPLET",
            "GLOBIGNORE",
        ] {
            cmd.env_remove(key);
        }
        cmd
    }

    #[track_caller]
    fn run(&self, script: &str, status: i32, stdout: impl AsRef<[u8]>) -> String {
        let out = self.shell().args(["-c", script]).output().unwrap();
        assert_eq!(out.status.code(), Some(status), "{script}: {out:?}");
        assert_eq!(out.stdout, stdout.as_ref(), "{script}: {out:?}");
        String::from_utf8(out.stderr).unwrap()
    }

    #[track_caller]
    fn check(&self, script: &str, stdout: &str) {
        let err = self.run(script, 0, stdout);
        assert!(err.is_empty(), "{script}: {err}");
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn temporary_strings_only_use_outer_attributes_on_the_first_append() {
    Work::new().check(
        r#"declare -i N=10; declare -l L=ab; declare -u U=ab
f() { echo "fn:$N|$L|$U"; N+=1; echo "$N"; }
N=2+3 L=XyZ U=XyZ printenv N L U
N=2+3 L=XyZ U=XyZ f
N=2 N+=3 printenv N
N+=5 L+=XyZ U+=XyZ printenv N L U
N+=2 N+=3 Y=$N printenv N Y
echo "$N|$L|$U""#,
        "2+3\nXyZ\nXyZ\nfn:2+3|XyZ|XyZ\n2+31\n23\n15\nabxyz\nABXYZ\n123\n123\n10|ab|AB\n",
    );
}

#[test]
fn readonly_prefix_warns_but_runs_builtins() {
    let w = Work::new();
    fs::write(w.0.join("show.sh"), "echo source=$RO\n").unwrap();
    let err = w.run(
        r#"readonly RO=orig
RO=bad true; echo true=$?
RO=bad :; echo colon=$?
RO=bad echo hi
RO=bad eval 'echo eval=$RO'
RO=bad source ./show.sh
RO=bad export EXPORTED=ok
RO=bad command echo command=$RO
RO=bad builtin echo builtin=$RO
echo "$EXPORTED:$RO""#,
        0,
        "true=0\ncolon=0\nhi\neval=orig\nsource=orig\ncommand=orig\nbuiltin=orig\nok:orig\n",
    );
    assert_eq!(err.matches("RO: readonly variable").count(), 8, "{err}");
    for (script, status) in [
        ("readonly RO=orig; RO=bad printenv RO", 1),
        (
            "set -o posix; readonly RO=orig; RO=bad :; echo skipped",
            127,
        ),
    ] {
        let err = w.run(script, status, "");
        assert!(err.contains("RO: readonly variable"), "{err}");
    }
}

#[test]
fn multiline_arithmetic_in_crlf_script_preserves_expanded_carriage_returns() {
    let w = Work::new();
    fs::write(
        w.0.join("arith.sh"),
        b"(( b = 1 +\r\n 2 ))\r\nc=$(( 3 +\r\n 4 ))\r\necho b=$b c=$c\r\n",
    )
    .unwrap();
    let out = w.shell().arg("arith.sh").output().unwrap();
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    assert_eq!(out.stdout, b"b=3 c=7\n");
    let err = w.run(r"x=$(printf '1\r+2'); echo $((x))", 1, "");
    assert!(err.contains("syntax error"), "{err}");
}

#[test]
fn negative_subscripts_only_abort_length_expansions() {
    let w = Work::new();
    let err = w.run(
        r#"s=abc; a=(x y)
echo "<${s[-1]}>|${s[-1]:-def}|<${a[-5]}>|${a[-1]}""#,
        0,
        "<>|def|<>|y\n",
    );
    assert_eq!(err.matches("bad array subscript").count(), 3, "{err}");
    for script in ["s=abc; echo ${#s[-1]}", "a=(x y); echo ${#a[-5]}"] {
        let err = w.run(script, 1, "");
        assert!(err.contains("bad array subscript"), "{err}");
    }
}

#[test]
fn heredoc_closes_substitution_before_pending_bodies() {
    let w = Work::new();
    for space in [" ", "\t  "] {
        let err = w.run(
            &format!("x=$(cat <<EOF\nhi\nEOF{space})\necho \"<$x>\""),
            0,
            "<hi>\n",
        );
        assert!(err.contains("delimited by end-of-file"), "{err}");
    }
    let script = "x=$(cat <<A; cat <<B\n1\nA)\n2\nB\n";
    let err = w.run(&format!("{script})"), 2, "");
    assert!(err.contains("syntax error"), "{err}");
    let err = w.run(&format!("{script}echo \"<$x>\""), 0, "<1\n2>\n");
    assert_eq!(err.matches("warning:").count(), 1, "{err}");
}

#[test]
fn substitution_in_heredoc_requires_a_separate_closing_line() {
    let w = Work::new();
    let err = w.run(
        "x=$(cat <<EOF\n$(cat <<IN\nhello\nIN)\nEOF\n)\necho \"rc=$? <$x>\"",
        0,
        "rc=1 <>\n",
    );
    assert!(
        err.contains("unexpected EOF while looking for matching `)'"),
        "{err}"
    );
    assert!(err.contains("wanted `IN'"), "{err}");
    w.check(
        "x=$(cat <<EOF\n$(cat <<IN\nhello\nIN\n)\nEOF\n)\necho \"<$x>\"",
        "<hello>\n",
    );
}

#[test]
fn c_locale_bracket_ranges_use_unsigned_bytes() {
    Work::new().check(
        r#"LC_ALL=C; lo=$'\x80'; mid=$'\x90'; hi=$'\xff'
[[ $mid == [$'\x80'-$'\xff'] ]]; echo pos=$?
[[ $mid == [^$lo-$hi] ]]; echo neg=$?
for c in "$lo" "$mid" "$hi" A; do
  case $c in [$lo-$hi]) echo match;; *) echo miss;; esac
done"#,
        "pos=0\nneg=1\nmatch\nmatch\nmatch\nmiss\n",
    );
}

#[test]
fn c_locale_literal_private_use_class_is_utf8() {
    Work::new().check(
        "LC_ALL=C; p='\u{10ff90}'; [[ $'\\xf4' == [$p] ]]; echo $?
[[ $'\\xbf' == [$p] ]]; echo $?
[[ $'\\xbf' == [$p-$'\\xff'] ]]; echo $?
[[ $'\\x81' == [$p-$'\\xff'] ]]; echo $?",
        "0\n1\n0\n1\n",
    );
}

#[cfg(unix)]
#[test]
fn raw_byte_glob_ranges() {
    use std::os::unix::ffi::OsStrExt;
    let w = Work::new();
    for b in [0x80, 0x90, 0x9f, 0xff] {
        let name = [b'f', b'_', b];
        fs::write(w.0.join(std::ffi::OsStr::from_bytes(&name)), "").unwrap();
    }
    let err = w.run(
        r#"LC_ALL=C
printf '%s\n' f_[$'\x80'-$'\x9f']
printf '%s\n' f_[^$'\x80'-$'\x9f']"#,
        0,
        b"f_\x80\nf_\x90\nf_\x9f\nf_\xff\n",
    );
    assert!(err.is_empty(), "{err}");
}

#[test]
fn prefix_subscripts_do_not_export_the_base_name() {
    let w = Work::new();
    let err = w.run(
        "a=(x y); a[0]=z printenv a; echo rc=$? a0=${a[0]}",
        0,
        "rc=1 a0=x\n",
    );
    assert!(err.contains("`a[0]': not a valid identifier"), "{err}");
    let err = w.run("a[2+3]=z printenv a", 1, "");
    assert!(err.contains("`a[2+3]': not a valid identifier"), "{err}");
}

#[test]
fn stars_before_extglob_negation_respect_empty_remainders() {
    Work::new().check(
        r#"shopt -s extglob
[[ '' == *!() ]]; echo $?
[[ '' == *!(a|) ]]; echo $?
[[ a == *!(a)*!(a) ]]; echo $?
[[ b == *!(b) ]]; echo $?
[[ ab == *!(b) ]]; echo $?
v=b; echo "${v%%*!(b)}|${v/*!(b)/Z}""#,
        "0\n0\n1\n1\n0\nb|Zb\n",
    );
}

#[test]
fn assignment_tildes_inside_parameter_words() {
    Work::new().check(
        r#"HOME=/myh; unset missing; present=yes
a=${missing:-~:~}; b=${present:+~:~:~}; c=${missing:-${present:+x:~}}
echo "$a|$b|$c"
echo ${missing:-~:~}
d="${missing:-~:~}"; echo "$d""#,
        "/myh:/myh|/myh:/myh:/myh|x:/myh\n/myh:~\n~:~\n",
    );
}

#[test]
fn mexican_spanish_printf_uses_comma_grouping() {
    Work::new().check(
        r#"LC_ALL=es_MX.utf8 printf "%'d\n" 1234567 -1234567"#,
        "1,234,567\n-1,234,567\n",
    );
}
