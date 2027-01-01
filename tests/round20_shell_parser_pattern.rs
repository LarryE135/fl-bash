//! Shell, parser and pathname compatibility checks for round 20.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Work(PathBuf);

impl Work {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "flash-r20-in-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn shell(&self) -> Command {
        let mut cmd = Command::new(std::env::var_os("R20_FLASH_SH")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_flash-sh").into()));
        cmd.current_dir(&self.0).env("LC_ALL", "C.UTF-8").env("LANG", "C.UTF-8");
        for key in ["BASH_ENV", "BASHOPTS", "SHELLOPTS", "POSIXLY_CORRECT", "FLASH_SH_ENCODED",
                    "FLASH_SH_APPLET", "FLASH_SH_NO_INPROC", "GLOBIGNORE"] {
            cmd.env_remove(key);
        }
        cmd
    }

    #[track_caller]
    fn run(&self, script: &str, status: i32) -> Output {
        let out = self.shell().args(["-c", script]).output().unwrap();
        assert_eq!(out.status.code(), Some(status), "{script}: {out:?}");
        out
    }

    #[track_caller]
    fn check(&self, script: &str, expected: &str) {
        let out = self.run(script, 0);
        assert!(out.stderr.is_empty(), "{script}: {out:?}");
        assert_eq!(String::from_utf8(out.stdout).unwrap(), expected, "{script}");
    }
}

impl Drop for Work {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

#[test]
fn literal_private_use_names_in_hash_and_compgen() {
    let w = Work::new();
    let name = "file-\u{10ff7f}\u{10ff80}q";
    fs::create_dir(w.0.join(name)).unwrap();
    w.check(&format!("hash -p '{name}' tool; hash -t tool; compgen -f file-; compgen -d file-"),
            &format!("{name}\n").repeat(3));
}

#[cfg(unix)]
#[test]
fn raw_hash_paths_and_completions() {
    use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt};
    let w = Work::new();
    let raw = std::ffi::OsStr::from_bytes(b"r\x80\xffz");
    let dir = w.0.join(raw);
    fs::create_dir(&dir).unwrap();
    let exe = dir.join("mytool");
    fs::write(&exe, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
    fs::hard_link(&exe, dir.join(raw)).unwrap();
    let out = w.run(r#"raw=$'r\x80\xffz'
PATH="$PWD/$raw"; mytool; hash -t mytool
hash mytool; hash -t mytool
hash -p "$PWD/$raw/mytool" mt; hash -t mt
compgen -f r; compgen -d r; compgen -c "$raw"
hash; hash -l"#, 0);
    assert!(out.stderr.is_empty(), "{out:?}");
    let mut expected = [exe.as_os_str().as_bytes(), b"\n"].concat().repeat(3);
    expected.extend(b"r\x80\xffz\n".repeat(3));
    assert!(out.stdout.starts_with(&expected), "{out:?}");
    assert_eq!(out.stdout.windows(exe.as_os_str().len()).filter(|s| *s == exe.as_os_str().as_bytes()).count(), 7);
}

#[cfg(unix)]
#[test]
fn native_and_inherited_environment_keys() {
    use std::os::unix::ffi::OsStrExt;
    let w = Work::new();
    for key in [b"RK_\x80\xffz".as_slice(), "PK_\u{10ff7f}\u{10ff80}q".as_bytes()] {
        for command in ["env", "/usr/bin/env", "bash -c /usr/bin/env"] {
            let out = w.shell().env(std::ffi::OsStr::from_bytes(key), "value")
                .args(["-c", command]).output().unwrap();
            let wanted = [key, b"=value"].concat();
            assert!(out.status.success() && out.stdout.split(|&b| b == b'\n').any(|s| s == wanted), "{command}: {key:?}");
        }
    }
}

#[test]
fn case_attributes_follow_current_ctype() {
    Work::new().check(r#"LC_ALL=C; declare -u U='café'; declare -l L='CAFÉ'; echo "$U|$L"
unset LC_ALL; LC_CTYPE=C
f() { local -u x=café; local -l y=CAFÉ; echo "$x|$y"; }; f
declare -au a=(café); a[1]=café; echo "${a[*]}"
LC_CTYPE=C.UTF-8; U=café; L=CAFÉ; echo "$U|$L""#,
        "CAFé|cafÉ\nCAFé|cafÉ\nCAFé CAFé\nCAFÉ|café\n");
}

#[test]
fn printf_grouping_uses_numeric_locale_before_padding() {
    Work::new().check(r#"LC_ALL=en_US.utf8 printf "%'d|%'i|%'u|%'0.2f\n" 1234567 -1234 12345 12345.67
LC_ALL=de_DE.utf8 printf "%'d|%'.2F|%'g|%'G\n" 1234567 12345,67 12345 12345
unset LC_ALL; LC_NUMERIC=en_US.utf8
printf "[%'+010d][%'-9u][%'010.1f]\n" 1234 1234 1234
LC_ALL=C printf "%'d\n" 12345
LC_ALL=POSIX printf "%'d\n" 12345
LC_ALL=fr_FR.utf8 printf "%'.2f\n" 12345,67
LC_ALL=de_CH.utf8 printf "%'d\n" 12345
LC_ALL=en_IN.utf8 printf "%'d\n" 12345678"#,
        "1,234,567|-1,234|12,345|12,345.67\n1.234.567|12.345,67|12.345|12.345\n[+00001,234][1,234    ][0001,234.0]\n12345\n12345\n12\u{202f}345,67\n12’345\n1,23,45,678\n");
}

#[test]
fn heredoc_newlines_follow_introducer() {
    let w = Work::new();
    for delim in ["<<EOF", "<<'EOF'", "<<-EOF"] {
        w.check(&format!("cat {delim}\nEOF\r\necho payload\nEOF\n"), "EOF\r\necho payload\n");
    }
    w.check("cat <<EOF\na\\\r\nb\nEOF\n", "a\\\r\nb\n");
    w.check("cat <<EOF\r\na\\\r\nb\r\nEOF\r\n", "ab\n");
}

#[test]
fn malformed_extglob_stops_with_its_word() {
    Work::new().check(r#"[[ '@([a|b)' == @([a|b) ]] && echo Y
shopt -s extglob
echo @([a)
echo [b]
echo @([a)[b] @([a)@([b])
[[ ')' == @([)]|a) ]] && echo valid"#, "Y\n@([a)\n[b]\n@([a)[b] @([a)@([b])\nvalid\n");
}

#[test]
fn missing_substring_offset_is_deferred() {
    let w = Work::new();
    for bad in ["${v:}", "${a[@]:}", "${@:}", "${*:}"] {
        let script = format!("v=abcd; a=(x y); set -- x y; echo {bad}; echo BAD");
        let out = w.run(&script, 1);
        assert!(out.stdout.is_empty() && String::from_utf8_lossy(&out.stderr).contains("bad substitution"));
        w.check(&format!("false && echo {bad}; echo ok"), "ok\n");
    }
    w.check(r#"s=abcd; echo "${s::2}|${s:2:}|${s::}""#, "ab||\n");
}

#[test]
fn continued_parameter_operators() {
    Work::new().check(r#"x=aabbcc; y=AbCd
echo "${x#\
#a}|${x%\
%c}|${x/\
/b/B}|${x^\
^}|${y,\
,}|${y~\
~}"
echo "${x@\
Q\
}|${x@\
U}""#, "abbcc|aabbc|aaBBcc|AABBCC|abcd|aBcD\n'aabbcc'|AABBCC\n");
}

#[test]
fn command_substitution_heredoc_warns_and_leaves_closing_paren() {
    let w = Work::new();
    for script in ["x=$(cat <<EOF\nhi\nEOF)\necho \"$x\"", "echo \"$(cat <<EOF\nhi\nEOF)\""] {
        let out = w.run(script, 0);
        assert_eq!(out.stdout, b"hi\n");
        assert!(String::from_utf8_lossy(&out.stderr).contains("delimited by end-of-file"), "{out:?}");
    }
    w.check("cat <<EOF\nEOF)\nEOF\n", "EOF)\n");
}

#[test]
fn tilde_stack_offsets() {
    Work::new().check(r#"mkdir d1 d2; start=$PWD
pushd d1 >/dev/null; pushd ../d2 >/dev/null
set -- ~+0 ~+1 ~+2 ~+3
[[ $1 == "$start/d2" && $2 == "$start/d1" && $3 == "$start" && $4 == '~+3' ]] && echo ok"#, "ok\n");
}

#[test]
fn tilde_before_colon_in_words_and_arrays() {
    Work::new().check(r#"HOME=/fh; PWD=/fp; OLDPWD=/fo
echo ~:foo ~+:foo ~-:foo ~:~
a=(~:~); echo "${a[0]}"; x=~:~; echo "$x""#, "/fh:foo /fp:foo /fo:foo /fh:~\n/fh:~\n/fh:/fh\n");
}

#[test]
fn escaped_wildcards_in_unquoted_parameters_are_literal() {
    let w = Work::new();
    #[cfg(unix)]
    fs::write(w.0.join("a*b"), "").unwrap();
    w.check(r#"shopt -s nullglob
for pat in 'a\*b' 'z\?z'; do set -- $pat; echo "$# [$1]"; done
shopt -s failglob; pat='z\*z'; echo $pat"#, "1 [a\\*b]\n1 [z\\?z]\nz\\*z\n");
}

#[test]
fn adjacent_globstars_walk_once() {
    Work::new().check(r#"shopt -s globstar
mkdir -p b/c; touch b/f
echo **/**; echo **/**/**; echo b/**; echo **/**/"#,
        "b b/c b/f\nb b/c b/f\nb/ b/c b/f\nb/ b/c/\n");
}

#[cfg(unix)]
#[test]
fn globstar_directory_links_are_leaves() {
    let w = Work::new();
    fs::create_dir_all(w.0.join("a/b")).unwrap();
    std::os::unix::fs::symlink("a", w.0.join("sym_dir")).unwrap();
    std::os::unix::fs::symlink(".", w.0.join("a/loop")).unwrap();
    w.check("shopt -s globstar; echo **/; echo a/**/; echo **/**",
            "a/ a/b/ a/loop/ sym_dir/\na/ a/b/ a/loop/\na a/b a/loop sym_dir\n");
}

#[test]
fn extquote_is_captured_when_reading_a_command() {
    Work::new().check(r#"unset v; shopt -u extquote; printf '[%s]\n' "${v:-$'a\nb'}"
shopt -s extquote; printf '[%s]\n' "${v:-$'a\nb'}"
printf '[%s]\n' "${v:-$'a\nb'}""#, "[a\nb]\n[$'a\\nb']\n[a\nb]\n");
}

#[test]
fn declaration_and_key_transforms_quote_control_bytes() {
    Work::new().check(r#"a=($'x\ny' $'a\tb')
printf '<%s>\n' "${a[@]@A}" "${a[@]@K}"
declare -A m=([$'k\n1']=$'v\n1')
printf '<%s>\n' "${m[@]@A}" "${m[@]@K}"
a=($'\xff'); echo "${a[@]@K}""#,
        r#"<declare>
<-a>
<a=([0]=$'x\ny' [1]=$'a\tb')>
<0 $'x\ny' 1 $'a\tb'>
<declare>
<-A>
<m=([$'k\n1']=$'v\n1' )>
<$'k\n1' $'v\n1' >
0 $'\377'
"#);
}

#[test]
fn prompt_octal_quoting_and_effective_uid() {
    let w = Work::new();
    #[cfg(unix)]
    let root = unsafe { libc::geteuid() } == 0;
    #[cfg(not(unix))]
    let root = false;
    w.check(r#"shopt -s promptvars
p='\000after'; q='\\"hi"'; t='\\`echo HI`'; u='\$'
printf '<%s>\n' "${p@P}" "${q@P}" "${t@P}" "${u@P}""#,
        &format!("<after>\n<\"hi\">\n<`echo HI`>\n<{}>\n", if root { "#" } else { "$" }));
}

#[test]
fn uppercase_transforms_preserve_single_character_width() {
    Work::new().check(r#"z=ßabc; echo "${z@u}|${z@U}"; z=éß; echo "${z@u}|${z@U}""#,
        "ßabc|ßABC\nÉß|Éß\n");
}

#[test]
fn invalid_transform_distinguishes_unset_and_empty() {
    let w = Work::new();
    w.check(r#"unset y; echo "${y@Z}"; echo AFTER"#, "\nAFTER\n");
    w.check(r#"unset y; echo "<${y[@]@Z}><${y[*]@Z}>"; declare -a y=(); echo "<${y[@]@Z}>""#, "<><>\n<>\n");
    w.run(r#"y=([2]=''); echo "${y[@]@Z}""#, 127);
    for value in ["", "1"] {
        let script = format!("v={value}; echo ${{v@Z}}\necho AFTER\n");
        let out = w.run(&script, 127);
        assert!(out.stdout.is_empty() && String::from_utf8_lossy(&out.stderr).contains("bad substitution"));
        fs::write(w.0.join("script"), script).unwrap();
        let file = w.shell().arg("script").output().unwrap();
        assert!(file.status.code() == Some(1) && file.stdout.is_empty(), "{file:?}");
    }
}

#[test]
fn c_locale_literal_case_folding_is_ascii_only() {
    Work::new().check(r#"shopt -s nocasematch
LC_ALL=C
[[ É == é ]] || echo distinct
[[ A == a ]] && echo ascii
[[ É == @(é) ]] || echo distinct
LC_ALL=C.UTF-8
[[ É == é ]] && echo unicode"#, "distinct\nascii\ndistinct\nunicode\n");
}

#[test]
fn escaped_range_upper_bounds() {
    Work::new().check(r#"p='[a-\z]'; q='[A-\]]'
[[ a == $p && m == $p && z == $p && A != $p ]] && echo letters
[[ A == $q && Z == $q && ']' == $q ]] && echo bracket"#, "letters\nbracket\n");
}

#[test]
fn leading_dots_in_extglob_alternatives() {
    Work::new().check(r#"shopt -s extglob globstar
touch .d1 .d2 d1; mkdir a; touch a/.adot a/af.txt
echo @(.d1|.d2) +(.d1)
echo ?(.)d1
echo @(|x).d1
echo **/@(.adot|af.txt)
echo @(@(.d1)|z)"#, ".d1 .d2 .d1\n.d1 d1\n@(|x).d1\na/.adot a/af.txt\n.d1\n");
}

#[test]
fn only_the_alternative_with_a_literal_dot_matches_hidden_files() {
    Work::new().check(r#"shopt -s extglob globstar
touch .a .b a b
echo @(.a|*)
echo **/@(*|.b)
echo @(.a|[.]*)
echo @(.b|!(x))
echo ?(.b|*)a
shopt -s dotglob
echo @(.a|*)"#, ".a a b\n.b a b\n.a\n.b a b\na\n.a .b a b\n");
}

#[test]
fn star_cannot_skip_excluded_final_character() {
    Work::new().check(r#"shopt -s extglob
for s in '' a b ab; do [[ $s == *!(b) ]] && echo "1:$s" || echo "0:$s"; done
[[ a == *!(a|b) ]] || echo excluded
[[ ab == a*!(b) ]] || echo prefix
v=b; echo "${v%%*!(b)}|${v/*!(b)/Z}""#, "1:\n1:a\n0:b\n1:ab\nexcluded\nprefix\nb|Zb\n");
}
