//! Round 20. Exercise shell dispatch, raw bytes, and CLI/standby classifier parity.
use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

fn shell(external: bool) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
    for name in [
        "FLASH_SH_APPLET",
        "FLASH_SH_ENCODED",
        "FLASH_SH_EXTRA_FDS",
        "FLASH_SH_NO_INPROC",
        "BASH_ENV",
        "GREP_COLORS",
        "GREP_COLOR",
        "LC_ALL",
        "LC_CTYPE",
        "LC_NUMERIC",
    ] {
        cmd.env_remove(name);
    }
    cmd.env("LANG", "C.UTF-8");
    if external {
        cmd.env("FLASH_SH_NO_INPROC", "1");
    }
    cmd
}

struct Work(PathBuf);
impl Work {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("flash-r20-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[track_caller]
fn run_in(work: Option<&Work>, script: &str, status: i32, expected: &[u8]) {
    for external in [false, true] {
        let mut cmd = shell(external);
        if let Some(work) = work {
            cmd.current_dir(&work.0);
        }
        let out = cmd.args(["-c", script]).output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(status),
            "{script}, external={external}, {out:?}"
        );
        assert_eq!(
            out.stdout, expected,
            "{script}, external={external}, {out:?}"
        );
        if script.contains("grep -E '{2}'") {
            assert_eq!(out.stderr, b"grep: warning: {...} at start of expression\n");
        } else if status == 0 {
            assert!(
                out.stderr.is_empty(),
                "{script}, external={external}, {out:?}"
            );
        }
    }
}

#[track_caller]
fn check(script: &str, expected: &[u8]) {
    run_in(None, script, 0, expected);
}

fn classify(script: &str, external: bool, standby: bool) -> Output {
    let mut cmd = shell(external);
    if standby {
        cmd.arg("--standby");
    } else {
        cmd.args(["--check=read-only", "--json"]);
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    if standby {
        let mut ready = [0; 4];
        child
            .stdout
            .as_mut()
            .unwrap()
            .read_exact(&mut ready)
            .unwrap();
        assert_eq!(&ready, b"FSHR");
        input.write_all(b"FSC1\0").unwrap();
        input
            .write_all(&(script.len() as u32).to_le_bytes())
            .unwrap();
    }
    input.write_all(script.as_bytes()).unwrap();
    drop(input);
    child.wait_with_output().unwrap()
}

#[track_caller]
fn policy(safe: bool, scripts: &[&str]) {
    for script in scripts {
        for external in [false, true] {
            let cli = classify(script, external, false);
            let worker = classify(script, external, true);
            assert_eq!(
                cli.status.code(),
                Some(i32::from(!safe)),
                "{script}: {cli:?}"
            );
            assert!(
                String::from_utf8_lossy(&cli.stdout).contains(&format!("\"safe\":{safe}")),
                "{script}: {cli:?}"
            );
            assert_eq!(
                (cli.status, cli.stdout, cli.stderr),
                (worker.status, worker.stdout, worker.stderr),
                "{script}"
            );
        }
    }
}

#[test]
fn indirect_files_and_output_prefix() {
    policy(
        false,
        &[
            "wc --files0-from=-",
            "wc --f=names",
            "du --files0-from names",
            "du --fi=names",
            "md5sum -c list",
            "md5sum --ch list",
            "sha256sum -bc list",
            "sha256sum --check list",
            "base64 --o=out",
            "base64 --out out",
        ],
    );
    policy(
        true,
        &["wc -- --files0-from=-", "md5sum -- -c", "sort -T -- -- -o"],
    );
}

#[test]
fn symlink_and_repository_options() {
    policy(
        false,
        &[
            "grep -nR x .",
            "fgrep --dereference-recursive x .",
            "egrep -e -- -R .",
            "find -L .",
            "find -H .",
            "find -- . -follow",
            "ls -alL",
            "ls --dereference",
            "du -L",
            "du --dereference",
            "git -C repo status",
            "git -Crepo log",
            "git --git-dir=repo status",
            "git --work-tree tree status",
            "git --bare log",
            "git --namespace=ns status",
        ],
    );
    policy(
        true,
        &[
            "grep -r x .",
            "grep -e -R f",
            "grep -- -R",
            "git log -C",
            "ls -- -L",
        ],
    );
}

#[test]
fn awk_policy_uses_identifiers_and_supported_flags() {
    policy(
        false,
        &[
            "awk 'BEGIN{ARGV[1]=\"file\"}1'",
            "awk '{print ARGC}'",
            "gawk -e 'BEGIN{print ARGV[1]}'",
            "awk -k 'BEGIN{system(\"cmd\")}'",
        ],
    );
    policy(
        true,
        &[
            "awk -k '{print $1}'",
            "awk -n '{print}'",
            "awk -N '1'",
            "awk --csv '{print}'",
            "awk --non-decimal-data '1'",
            "awk '/ARGV/ {print \"ARGC\", myARGV} # ARGV'",
        ],
    );
}

#[test]
fn sed_filename_and_byte_transliteration() {
    let dir = Work::new("sed");
    let name = "f_\u{10ff7f}\u{10ff80}";
    fs::write(dir.0.join(name), b"hello\n").unwrap();
    run_in(
        Some(&dir),
        &format!("sed -n F '{name}'"),
        0,
        format!("{name}\n").as_bytes(),
    );
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let raw = std::ffi::OsStr::from_bytes(b"raw_\x80\xff");
        fs::write(dir.0.join(raw), b"hello\n").unwrap();
        run_in(
            Some(&dir),
            r"sed -n F $'raw_\x80\xff'",
            0,
            b"raw_\x80\xff\n",
        );
    }
    for locale in ["C", "C.UTF-8"] {
        check(
            &format!(
                r#"printf 'a\xfex\n' | LC_ALL={locale} sed "y/a$(printf '\xfe')/$(printf '\x80')b/""#
            ),
            b"\x80bx\n",
        );
    }
    run_in(None, "printf 'aéb\\n' | LC_ALL=C sed 'y/é/X/'", 1, b"");
    check("printf 'aéb\\n' | LC_ALL=C sed 'y/é/XY/'", b"aXYb\n");
    check("printf 'aéb\\n' | LC_ALL=C.UTF-8 sed 'y/é/X/'", b"aXb\n");
}

#[test]
fn sed_case_escapes_respect_ctype() {
    for (op, expected) in [("u", "éaB"), ("U", "éAB"), ("l", "éaB"), ("L", "éab")] {
        check(
            &format!(r"printf 'éaB\n' | LC_ALL=C sed 's/.*/\{op}&/'"),
            format!("{expected}\n").as_bytes(),
        );
    }
    check(
        r"printf 'éaB\n' | LC_ALL=C.UTF-8 sed 's/.*/\u&/'",
        "ÉaB\n".as_bytes(),
    );
}

#[test]
fn unicode_posix_classes_and_nbsp() {
    for (class, expected) in [
        ("graph", "é\n…\n\u{a0}\n"),
        ("print", "é\n…\n\u{a0}\n"),
        ("punct", "…\n\u{a0}\n"),
    ] {
        let input = r"printf 'é\n…\n\xc2\xa0\n' | LC_ALL=C.UTF-8";
        check(
            &format!("{input} grep '[[:{class}:]]'"),
            expected.as_bytes(),
        );
        check(
            &format!("{input} sed -n '/[[:{class}:]]/p'"),
            expected.as_bytes(),
        );
    }
}

#[test]
fn awk_logical_match_indices() {
    check(
        r#"printf 'a\xf4\x8f\xbd\xbf\xf4\x8f\xbe\x80ZZZ\n' | awk '{match($0,/Z+/); print RSTART,RLENGTH,length($0),index($0,"Z"); match($0,/(a.*)(Z+)/,m); print RSTART,RLENGTH,m[1,"length"],m[2,"start"],m[2,"length"]}'"#,
        b"4 3 6 4\n1 6 5 6 1\n",
    );
}

#[test]
fn awk_c_bytes_case_and_captures() {
    check(
        r#"LC_ALL=C awk 'BEGIN{IGNORECASE=1; print ("é"~/^.$/),("é"~/^..$/),("é"~/^\w$/),("cafÉ"~/café/); s="cafÉ"; print gsub(/café/,"X",s),s}'"#,
        "0 1 0 0\n0 cafÉ\n".as_bytes(),
    );
    check(
        r#"printf 'é\n' | LC_ALL=C awk '{match($0,/(.)(.)/,a);print RSTART,RLENGTH,a[2,"start"],a[2,"length"];print gsub(/./,"x"),$0}'"#,
        b"1 2 2 1\n2 xx\n",
    );
    check(
        r#"printf 'a\xe9b\n' | LC_ALL=C awk '{print match($0,/\xe9/),RLENGTH,($0~/^a.b$/);print gsub(/\xe9/,"!",$0),$0}'"#,
        b"2 1 1\n1 a!b\n",
    );
    check(
        r#"printf 'é\n' | LC_ALL=C awk '/^..$/{print}'"#,
        "é\n".as_bytes(),
    );
    check(
        r#"LC_ALL=C awk 'BEGIN{s="é";p="^..$"; print (s~p), split(s,a,/./),gensub(/./,"X","g",s)}'"#,
        b"1 3 XX\n",
    );
}

#[test]
fn awk_unicode_posix_classes() {
    check(
        r#"LC_ALL=C.UTF-8 awk 'BEGIN{print ("é"~/^[[:alpha:]]$/),("é"~/^[[:lower:]]$/),("É"~/^[[:upper:]]$/),("é"~/^[[:alnum:]]$/),("…"~/^[[:punct:]]$/),("é"~/^[[:graph:]]$/),("é"~/^[[:print:]]$/)}'"#,
        b"1 1 1 1 1 1 1\n",
    );
}

#[test]
fn awk_lc_numeric_precedence_and_opt_in() {
    check(
        r#"LC_ALL=de_DE.utf8 awk -N 'BEGIN{print sprintf("%s",1.5),1.5 "x","x" 1.5}'"#,
        b"1,5 1,5x x1,5\n",
    );
    for flag in ["-N", "--use-lc-numeric", "--posix"] {
        check(
            &format!(
                r#"LC_ALL=de_DE.utf8 awk {flag} 'BEGIN{{printf "v.%.2f\n",1.5;print sprintf("%.2f",1.5),1.5}}'"#
            ),
            b"v.1,50\n1,50 1,5\n",
        );
    }
    check(
        r#"LC_ALL=de_DE.utf8 awk 'BEGIN{printf "%.2f\n",1.5}'"#,
        b"1.50\n",
    );
    check(
        r#"LC_ALL=C LC_NUMERIC=de_DE.utf8 awk -N 'BEGIN{printf "%.2f\n",1.5}'"#,
        b"1.50\n",
    );
    check(
        r#"export LC_NUMERIC=de_DE.utf8; printf '1,5\n' | awk -N '{printf "%.2f\n",$1+1}'"#,
        b"2,50\n",
    );
}

#[test]
fn grep_word_backtracking() {
    check("grep -Ew 'foo.?' <<< 'foo!bar'", b"foo!bar\n");
    check("grep -Ewo 'foo.?' <<< 'foo!bar'", b"foo\n");
    check("grep -Ewo '[^a]+' <<< 'AA-cbc a'", b"AA-cbc\n");
    check(r"grep -w 'foo.\?' <<< 'foo!bar'", b"foo!bar\n");
    check(r"printf 'foo!bar\0' | grep -zPw 'foo.?'", b"foo!bar\0");
    run_in(None, "grep -Ew 'foo.?$' <<< 'foo!bar'", 1, b"");
}

#[test]
fn grep_device_options_and_directory_trimming() {
    let dir = Work::new("grep");
    fs::create_dir(dir.0.join("b")).unwrap();
    fs::write(dir.0.join("b/skip"), b"hit\n").unwrap();
    fs::write(dir.0.join("ok"), b"hit\n").unwrap();
    for option in ["-D skip", "-Dread", "--devices=skip", "--devices read"] {
        run_in(Some(&dir), &format!("grep {option} hit ok"), 0, b"hit\n");
    }
    for args in ["-D bad hit ok", "--devices=bad hit ok", "-D"] {
        run_in(Some(&dir), &format!("grep {args}"), 2, b"");
    }
    run_in(
        Some(&dir),
        "grep -rh --exclude-dir='b///' hit .",
        0,
        b"hit\n",
    );
    #[cfg(windows)]
    run_in(
        Some(&dir),
        r"grep -rh --exclude-dir='b\' hit .",
        0,
        b"hit\n",
    );
    #[cfg(unix)]
    {
        let _socket = std::os::unix::net::UnixListener::bind(dir.0.join("socket")).unwrap();
        assert!(Command::new("mkfifo")
            .arg(dir.0.join("pipe"))
            .status()
            .unwrap()
            .success());
        run_in(
            Some(&dir),
            "timeout 5 grep -Dskip hit /dev/null socket pipe",
            1,
            b"",
        );
    }
}

#[test]
fn grep_anchor_and_gnu_intervals() {
    for pat in ["^^a", r"\(^^a\)"] {
        check(&format!(r"grep -G '{pat}' <<< $'^a\na'"), b"^a\n");
    }
    check(r"grep -G '^*' <<< $'*a\na'", b"*a\n");
    check(r"grep -E '{2}' <<< $'{2}\naa'", b"{2}\naa\n");
    check(r"grep -E 'a{,}' <<< $'a{,}\na\nb'", b"a{,}\na\nb\n");
    check(r"grep -Eo 'a{,}' <<< 'baaac'", b"aaa\n");
}

#[test]
fn pcre_properties_and_contiguous_matches() {
    for (prop, sample) in [
        ("L", "café"),
        ("Lu", "É"),
        ("Ll", "é"),
        ("Lt", "ǅ"),
        ("Lm", "ʰ"),
        ("Lo", "中"),
        ("N", "Ⅻ"),
        ("Nd", "١"),
        ("P", "…"),
        ("S", "€"),
        ("Z", "\u{a0}"),
        ("C", "\u{e000}"),
        ("M", "\u{301}"),
        ("Xan", "字2"),
        ("Xwd", "字_2"),
        ("Xsp", " \t"),
    ] {
        check(
            &format!(r"grep -Px '\p{{{prop}}}+' <<< '{sample}'"),
            format!("{sample}\n").as_bytes(),
        );
    }
    check(r"grep -Po '\pL+' <<< '123café456'", "café\n".as_bytes());
    check(r"grep -Po '\PL+' <<< 'abc123é'", b"123\n");
    check(r"grep -Po '\P{Lu}+' <<< 'ABC123'", b"123\n");
    check(r"grep -Po '[\p{Lu}\p{Nd}]+' <<< 'qABC123'", b"ABC123\n");
    check(r"grep -Po '\Ga' <<< 'aaaba'", b"a\na\na\n");
    run_in(None, r"grep -Po '\Ga' <<< 'baa'", 1, b"");
    run_in(None, r"grep -P '\p{Unknown}' <<< abc", 2, b"");
}

#[test]
fn grep_selected_and_context_colors() {
    let script = |flags: &str, caps: &str| {
        format!(
            r"printf 'a\nbXc\nd\n' | GREP_COLORS='sl=31:cx=32:ms=33:mc=34:ne{caps}' grep {flags} --color=always -C1 X"
        )
    };
    check(
        &script("", ""),
        b"\x1b[32ma\x1b[m\n\x1b[31mb\x1b[33mX\x1b[m\x1b[31mc\x1b[m\n\x1b[32md\x1b[m\n",
    );
    check(
        &script("-v", ""),
        b"\x1b[31ma\x1b[m\n\x1b[32mb\x1b[34mX\x1b[m\x1b[32mc\x1b[m\n\x1b[31md\x1b[m\n",
    );
    check(
        &script("-v", ":rv"),
        b"\x1b[32ma\x1b[m\n\x1b[31mb\x1b[34mX\x1b[m\x1b[31mc\x1b[m\n\x1b[32md\x1b[m\n",
    );
}
