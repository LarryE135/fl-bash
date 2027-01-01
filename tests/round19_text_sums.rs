//! Round 19 text and checksum regressions. Exercise both pipeline execution modes.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Work(PathBuf);

impl Work {
    fn new() -> Self {
        static ID: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "flash-r19-text-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn command(&self, no_inproc: bool) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
        cmd.current_dir(&self.0)
            .env("LC_ALL", "C")
            .env_remove("BASH_ENV")
            .env_remove("FLASH_SH_APPLET")
            .env_remove("FLASH_SH_ENCODED")
            .env_remove("FLASH_SH_NO_INPROC");
        if no_inproc {
            cmd.env("FLASH_SH_NO_INPROC", "1");
        }
        cmd
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[track_caller]
fn both(script: &str) -> Output {
    let run = |no_inproc| {
        let dir = Work::new();
        dir.command(no_inproc)
            .args(["-c", script])
            .output()
            .unwrap()
    };
    let out = run(false);
    let external = run(true);
    assert_eq!(
        out.status.code(),
        external.status.code(),
        "{script}: {out:?} vs {external:?}"
    );
    assert_eq!(out.stdout, external.stdout, "{script}");
    assert_eq!(out.stderr, external.stderr, "{script}");
    out
}

#[track_caller]
fn check(script: &str, expected: &[u8]) {
    let out = both(script);
    assert!(
        out.status.success() && out.stderr.is_empty(),
        "{script}: {out:?}"
    );
    assert_eq!(out.stdout, expected, "{script}");
}

#[test]
fn join_trailing_blank_replacement() {
    check(
        r"printf 'a x \ne 2 \n' > f1; printf 'a y\n' > f2
join -e NA f1 f2
join -a 1 -e EMPTY f1 f2",
        b"a x NA y\na x EMPTY y\ne 2 EMPTY\n",
    );
}

#[test]
fn unexpand_last_finite_stop_and_initial_single_space() {
    check(
        r"printf '1234567  x\n1234567   x\n12345678    x\n123  x\n' | unexpand -t 4,8
printf ' a b\n \x08 ' | unexpand -a -t 1",
        b"1234567  x\n1234567   x\n12345678    x\n123\t x\n\ta b\n\t\x08 ",
    );
}

#[test]
fn unexpand_exhaustion_lasts_until_newline() {
    check(
        r"printf '12345678 \x08\x08\x08  \n12345678\x08\x08  \n' | unexpand -t 4,8
printf ' a b\n' | unexpand -t 1",
        b"12345678 \x08\x08\x08  \n12345678\x08\x08\t\n\ta b\n",
    );
}

#[test]
fn unexpand_empty_tab_list_defaults_to_eight() {
    check(
        r"printf '        x\n' | unexpand -t ''
printf '        y\n' | unexpand -t ','",
        b"\tx\n\ty\n",
    );
    assert!(!both("unexpand -t 0").status.success());
}

#[test]
fn raw_bytes_and_literal_private_use_characters() {
    check(
        r"shuf -e $'\x80\xff'
shuf -e $'\xf4\x8f\xbd\xbf\xf4\x8f\xbe\x80\xf4\x8f\xbf\xbf'
printf 'a\nb\n' > f1; printf 'b\nc\n' > f2
comm --output-delimiter=$'\xff' f1 f2
paste -d $'\xff' f1 f2
printf 'a\xffb\xff' | tac -s $'\xff'
printf 'a\xffb\xff' | tac -s$'\xff'
printf 'a\xffb\xff' | tac --sep=$'\xff'",
        b"\x80\xff\n\xf4\x8f\xbd\xbf\xf4\x8f\xbe\x80\xf4\x8f\xbf\xbf\na\n\xff\xffb\n\xffc\na\xffb\nb\xffc\nb\xffa\xffb\xffa\xffb\xffa\xff",
    );
}

#[test]
fn tac_regex_separators_preserve_raw_and_literal_pua_bytes() {
    check(
        r"printf 'a\xffb\xff' | tac -rs $'\xff'
printf 'a\xf4\x8f\xbe\x80b\xf4\x8f\xbe\x80' | tac --reg --sep=$'\xf4\x8f\xbe\x80'",
        b"b\xffa\xffb\xf4\x8f\xbe\x80a\xf4\x8f\xbe\x80",
    );
}

#[test]
fn raw_byte_field_and_section_delimiters() {
    check(
        r"printf '1\xffb\n2\xffa\n' | sort -t $'\xff' -k2,2
printf 'a\xff1\nb\xff2\n' > f1; printf 'a\xffx\n' > f2
join -t $'\xff' -a 1 -e $'\x80' -o 0,1.2,2.2 f1 f2
printf '\xff:\nfoo\n' | nl -d $'\xff:' -fa
printf '\xff:\nbar\n' | nl -d $'\xff' -fa",
        b"2\xffa\n1\xffb\na\xff1\xffx\nb\xff2\xff\x80\n\n     1\tfoo\n\n     1\tbar\n",
    );
}

#[test]
fn paste_cycles_decoded_bytes_and_empty_delimiters() {
    check(
        r"printf 'a\nb\nc\nd\ne\n' | paste -sd $'é\\0\xff'
printf '1\n' > a; printf '2\n' > b
paste -d 'é' a b
paste -d 'é,' a b a
printf 'a\nb\nc\nd\ne\n' | paste -sd $'\xf4\x8f\xbe\x80'",
        b"a\xc3b\xa9cd\xffe\n1\xc32\n1\xc32\xa91\na\xf4b\x8fc\xbed\x80e\n",
    );
}

#[cfg(unix)]
#[test]
fn unix_raw_argv_is_decoded_once() {
    use std::os::unix::ffi::OsStrExt;
    for no_inproc in [false, true] {
        let work = Work::new();
        let out = work
            .command(no_inproc)
            .args(["-c", r#"shuf -e "$1"; expr "$1" '<' 'é'"#, "sh"])
            .arg(std::ffi::OsStr::from_bytes(b"\x80"))
            .output()
            .unwrap();
        assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
        assert_eq!(out.stdout, b"\x80\n1\n");
    }
}

#[test]
fn random_sort_normalizes_before_hashing_and_tie_breaks() {
    check(
        r"printf 'a\nA\n' | sort -Rfu
printf 'a-b\nab\n' | sort -Rdu
printf 'a\x01b\nab\n' | sort -Riu
printf '1 A\n2 a\n' | sort -u -k2,2Rf",
        b"a\na-b\na\x01b\n1 A\n",
    );
}

#[test]
fn numeric_suffix_width_ignores_leading_zeros() {
    check(
        r"printf 'a\nb\n' > f
split -l1 --numeric-suffixes=007 f p_
split --numeric-suffixes=0001 f q_
split --numeric-suffixes=100 f r_
split -a 3 --numeric-suffixes=007 f s_
split --numeric-suffixes= f t_
cat p_07 p_08 q_01 r_100 s_007 t_00",
        b"a\nb\na\nb\na\nb\na\nb\na\nb\n",
    );
}

#[test]
fn expr_gnu_bre_and_raw_comparison() {
    check(
        r#"expr 'foo123!' : '\w\+'
expr 'foo bar' : 'foo\>'
expr '  x' : '\s\+'
expr '!._x' : '\W\+'
expr 'abc def' : '\S\+'
expr 'a_b' : '\<a\B_b\b'
expr 'ok' : '\`ok'"\\'"
expr 'a!' : 'a\B!'
expr $'\x80' '<' 'é'"#,
        b"6\n3\n2\n2\n3\n3\n2\n0\n1\n",
    );
}

#[test]
fn human_sort_underflow_keeps_sign_and_unit() {
    let tiny = format!("0.{}1K", "0".repeat(350));
    check(
        &format!("printf '%s\\n' 1K 500 {tiny} 0 -500 -{tiny} | sort -h"),
        format!("-{tiny}\n-500\n0\n500\n{tiny}\n1K\n").as_bytes(),
    );
}

#[test]
fn vertical_tab_in_general_sort_and_numeric_options() {
    check(
        r"printf '\x0b10\n2\n\x0c1\n\r5\n' | sort -g
seq $'\x0b1' 3
printf 'abcdef\n' | fold -w $'\x0b3'
printf 'a 1\nb 1\n' | uniq -f $'\x0b1'
printf '1\n2\n3\n' | head -n $'\x0b2'
printf '1\n2\n3\n' | tail -n $'\x0b1'
printf 'x\n' | nl -w $'\x0b1' -v $'\x0b2'
printf 'a 1\n' > a; printf 'b 1\n' > b
join -j $'\x0b2' a b
split -l $'\x0b1' a x; cat xaa
shuf -n $'\x0b1' -e z
printf abc | base64 -w $'\x0b2'
printf A | od -An -tx1 -N $'\x0b1' -w$'\x0b1'",
        b"\x0c1\n2\n\r5\n\x0b10\n1\n2\n3\nabc\ndef\na 1\n1\n2\n3\n2\tx\n1 a b\na 1\nz\nYW\nJj\n 41\n",
    );
}

#[test]
fn nl_backreferences_search_each_numbering_section() {
    check(
        r"printf 'aa\nab\nbb\n' | nl -b 'p\(a\)\1'
printf '::::::\nzaa\n::::\nxx\n::\nbaab\n' | nl -d :: -w1 -h 'p\(a\)\1' -b 'p\(.\)\1' -f 'p\(a\)\1'",
        b"     1\taa\n       ab\n       bb\n\n1\tzaa\n\n1\txx\n\n1\tbaab\n",
    );
    check(
        r"printf 'éé\nøø\n' | LC_ALL=C.UTF-8 nl -w1 -b 'p\([é]\)\1'
printf 'a\0\0\nxx\n' | nl -w1 -b 'p\(.\)\1'",
        "1\téé\n  øø\n  a\0\0\n1\txx\n".as_bytes(),
    );
    assert!(!both(r"nl -b 'p\1'").status.success());
}

#[test]
fn nl_literal_dot_inside_posix_bracket_expression() {
    check(
        r"printf 'aa\n..\n00\n' | nl -w1 -b 'p\([[:alpha:].]\)\1'
printf 'aa\n..\n00\n' | nl -w1 -b 'p[[:alpha:].]'",
        b"1\taa\n2\t..\n  00\n1\taa\n2\t..\n  00\n",
    );
}

#[test]
fn abbreviated_long_options_in_pipelines_and_command_substitution() {
    check(
        r#"printf 'a\n\n\nb\n' | cat --sque
printf 'a\nb\nc\n' | head --lin=2 | tail --lin=1
printf 'a:b:c\n' | cut --del=: --fie=2 --out='|' --comp
printf 'YWJj!\n' | base64 --dec --ign; echo
printf '%s\n' "$(printf 'a\nb\nc\n' | head --lin=2 | tail --lin=1)"
printf '%s\n' "$(printf 'x:y\n' | cut --del=: --fie=2 | tr --del x)"
printf '%s\n' "$(printf YWJj | base64 --dec --ign)"
printf '%s\n' "$(printf 'a b\n' | wc --lin --wor --byt)""#,
        b"a\n\nb\nb\na|c\nabc\nb\ny\nabc\n      1       2       4\n",
    );
}

#[test]
fn abbreviated_long_options_for_files_and_records() {
    check(
        r"printf 'a 1\n' > f1; printf 'a x\n' > f2
join --check f1 f2
comm --tot f1 f1
printf '1\n2\n' | paste --ser --del=,
printf 'a:b:' | tac --bef --sep=:
printf 'a\n' | nl --body=a --number-w=3
printf 'ab cd ef\n' | fold --spa --wid=5
printf '\ta\tb\n' | expand --ini --tab=4
printf '    a    b\n' | unexpand --fir --tab=4
printf 'ABCD' | od --add=x --for=x1 --out
seq --sep=, --eq 8 10
printf hi | tee --app sink; cat sink; echo
basename --mul /a/b /c/d
dirname --ze /a/b
split --byt=2 f1 p_; cat p_aa p_ab",
        b"a 1 x\n\t\ta 1\n0\t0\t1\ttotal\n1,2\n::ba  1\ta\nab \ncd ef\n    a\tb\n\ta    b\n000000 41 42 43 44\n000004\n08,09,10\nhihi\nb\nd\n/a\0a 1\n",
    );
}

#[test]
fn abbreviated_uniq_modes_and_checksum_options() {
    check(
        r"printf 'a\na\nb\nb\n' | uniq --all-repeated=sep
printf 'a\na\nb\n' | uniq --group=prep
printf 'a\n' | uniq --group=ap
printf 'b\n' | uniq --group=bo
printf abc > f
md5sum --ta f | md5sum --ch --qu - &&
sha256sum --ta f | sha256sum --ch --qu -",
        b"a\na\n\nb\nb\n\na\na\n\nb\na\n\n\nb\n\n",
    );
}

#[test]
fn ambiguous_prefixes_fail_and_operands_are_untouched() {
    for cmd in [
        "cat --num",
        "cut --c=1",
        "nl --number=2",
        "tail --s",
        "split --lin=2",
        "od --s=2",
        "uniq --group=",
        "md5sum --t",
        "sha256sum --st",
    ] {
        let out = both(cmd);
        assert!(
            !out.status.success() && !out.stderr.is_empty(),
            "{cmd}: {out:?}"
        );
    }
    check(
        r"printf ok > ./--sque; cat -- --sque
printf 'a:b:c\n' | cut --del=: --fie=1,3 --out --comp
basename -- --mul",
        b"oka--compc\n--mul\n",
    );
}
