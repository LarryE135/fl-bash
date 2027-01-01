//! Wave 1B regressions. Checker cases are analyzed only, never executed.
use std::io::Write;
use std::process::{Command, Output, Stdio};

#[track_caller]
fn run(args: &[&str], input: &[u8], code: i32) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_flash-sh"))
        .args(args)
        .current_dir(std::env::temp_dir())
        .env("LC_ALL", "C.UTF-8")
        .env("R12_AWK_ENV", "old")
        .env_remove("BASH_ENV")
        .env_remove("FLASH_SH_APPLET")
        .env_remove("FLASH_SH_NO_INPROC")
        .env_remove("FLASH_SH_EXTRA_FDS")
        .env_remove("FLASH_SH_ENCODED")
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
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
    out
}

#[track_caller]
fn check(script: &str, safe: bool) {
    let code = i32::from(!safe);
    let cli = run(&["--check=read-only", "--json", "-c", script], &[], code);
    let json = String::from_utf8(cli.stdout).unwrap();
    assert!(
        json.contains(&format!(r#""safe":{safe},"#)),
        "{script}: {json}"
    );
    let mut frame = b"FSC1\0".to_vec();
    frame.extend_from_slice(&(script.len() as u32).to_le_bytes());
    frame.extend_from_slice(script.as_bytes());
    let response = run(&["--standby"], &frame, code);
    assert_eq!(
        response.stdout,
        format!("FSHR{json}").as_bytes(),
        "{script}"
    );
}

#[track_caller]
fn ok(script: &str, input: &str, expected: &str) {
    let out = run(&["-c", script], input.as_bytes(), 0);
    assert!(out.stderr.is_empty(), "{script}: {out:?}");
    assert_eq!(String::from_utf8(out.stdout).unwrap(), expected, "{script}");
}

#[test]
fn git_blame_separator_as_option_argument() {
    for sub in ["blame", "annotate"] {
        for opt in [
            "--contents",
            "--con",
            "--ignore-rev",
            "--ignore-revs-file",
            "--ignore-revs-f",
        ] {
            check(
                &format!("git {sub} {opt} -- --output=.git/hooks/sample HEAD"),
                false,
            );
            check(&format!("git {sub} {opt} HEAD -- --output=path"), true);
        }
    }
    check("git blame --ignore-rev -- --output=outside.txt HEAD", false);
    check("git blame --contents -- -o outside.txt HEAD", false);
}

#[test]
fn git_read_only_queries() {
    for option in [
        "--contains",
        "--no-contains",
        "--merged",
        "--no-merged",
        "--points-at",
    ] {
        check(&format!("git tag {option} HEAD"), true);
        check(&format!("git tag {option} -d v1"), false);
    }
    check("git tag -ln && git tag -li && git tag -n 5 && git --no-advice status
           git reflog -n 5 HEAD && git config get --all user.name && git config --get-color color.ui red", true);
    for script in [
        "git tag v1.0",
        "git tag -d v1.0",
        "git tag -a t",
        "git tag -f t",
        "git tag -ld t",
        "git reflog expire HEAD",
        "git reflog delete HEAD",
        "git config get --all a.b val",
    ] {
        check(script, false);
    }
}

#[test]
fn extension_globs_and_inspection_applets() {
    check(
        "ls *.txt && cat *.txt && wc -l *.rs && grep -n hello *.txt && head -n 5 *.txt
           printenv PATH && expand data && expr 1 + 2 && cygpath -w . && command -v git && type echo
           awk --version && awk -V && sed --help && sed --follow-symlinks -n '1p' data
           echo hi > /dev/stdout && shuf -n 1 data && shuf -e -- -o && cat -- *",
        true,
    );
    for script in [
        "cat *",
        "ls ?file",
        "sort *.txt",
        "sed -n 'p' *.rs",
        "awk '1' *.txt",
        "command rm file",
        "shuf *.txt",
        "shuf -o out",
        "shuf -ezoout a b",
        "shuf --output=out",
        "shuf --out=out",
        "shuf --random-source -- --output=out",
        "echo hi > /dev/stdout.txt",
    ] {
        check(script, false);
    }
}

#[test]
fn awk_substitution_resolves_one_target() {
    ok(
        r#"awk 'BEGIN {
        a[1]="foo"; a[2]="foo"; i=0; sub(/foo/,"bar",a[++i]); print i,a[1],a[2]
        b[1][1]="foo"; p="o+"; gsub(p,"O",b[++x][++y]); print x,y,b[1][1]
        $0="foo bar"; i=-1; sub(/foo/,"BAR",$(++i)); print i,$0
        $0="foo bar"; i=2; sub(/^/,"x",$(++i)); print i,$0
        IGNORECASE=1; $0="éfoo"; i=0; sub(/FOO/,"bar",$(++i)); print i,$0
    }'"#,
        "",
        "1 bar foo\n1 1 fO\n0 BAR bar\n3 foo bar x\n1 ébar\n",
    );
}

#[test]
fn awk_compound_field_and_increment() {
    ok(
        r#"awk 'BEGIN {
        $0="10 20"; k=0; $(++k)+=5; print k,$0
        k=0; n=++$(++k); print k,n,$0
        k=0; n=$(++k)--; print k,n,$0
    }'"#,
        "",
        "1 15 20\n1 16 16 20\n1 16 15 20\n",
    );
}

#[test]
fn awk_value_orders_use_key_tiebreaker() {
    for kind in ["num", "str", "type"] {
        for (dir, expected) in [("asc", "abc\nabc\n"), ("desc", "cba\ncba\n")] {
            let script = format!(
                r#"awk 'BEGIN {{
                a["b"]=2; a["c"]=2; a["a"]=2; order="@val_{kind}_{dir}"
                PROCINFO["sorted_in"]=order
                for(k in a) printf "%s",k
                print ""; asorti(a,b,order); print b[1] b[2] b[3]
            }}'"#
            );
            ok(&script, "", expected);
        }
    }
}

#[test]
fn awk_getline_resolves_even_on_eof_or_error() {
    ok(
        r#"awk 'BEGIN {
        print (getline a[++i]),i,length(a),a[i]
        print (getline a[++i]),i,length(a)
        print (getline b[++x][++y] < "r12-missing-dir/none"),x,y,length(b),length(b[x])
        print ("true" | getline c[++j]),j,length(c)
        print (getline d[++k] < "/dev/stdin"),k,length(d)
        print (("echo " ++n) | getline p[++n]),n,p[2]
    }'"#,
        "row\n",
        "1 1 1 row\n0 2 2\n-1 1 1 1 1\n0 1 1\n0 1 1\n1 2 1\n",
    );
    let out = run(&["-c", "awk 'BEGIN {a[1][1]=1; getline a[1]}'"], &[], 2);
    assert!(!out.stderr.is_empty());
}

#[test]
fn awk_long_options_and_environment() {
    ok(
        r#"awk --field-separator=: --assign n=5 --source='{print n,$2}'"#,
        "a:b\n",
        "5 b\n",
    );
    ok(
        r#"awk --field-separator : --assign=n=6 --source '{print n,$2}'"#,
        "a:b\n",
        "6 b\n",
    );
    for option in ["--file=-", "--file -"] {
        ok(&format!("awk {option}"), "BEGIN{print 7}\n", "7\n");
    }
    ok(
        r#"awk 'BEGIN {
        ENVIRON["R12_AWK_ENV"]="new"; system("printenv R12_AWK_ENV")
        delete ENVIRON["R12_AWK_ENV"]; print system("printenv R12_AWK_ENV")
        print sprintf("%+g",1e400); printf "%+f\n",1e400
        print sprintf("%+g", "+inf")
    }'"#,
        "",
        "new\n1\n+inf\n+inf\n+inf\n",
    );
}

#[test]
fn closed_standard_streams() {
    for (script, code) in [
        ("awk 'BEGIN{print 1}' 1>&-", 1),
        ("awk '1' 1>&-", 1),
        ("awk '{print}' <&-", 2),
        ("sed p <&-", 4),
        ("sed p 1>&-", 4),
    ] {
        let out = run(&["-c", script], b"x\n", code);
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("Bad file descriptor"),
            "{script}: {out:?}"
        );
    }
    ok("awk 'BEGIN{print 1}' <&-", "", "1\n");
    ok("sed -n d 1>&-", "x\n", "");
}

#[test]
fn sed_sandbox_validates_nested_actions_before_execution() {
    ok("sed --sandbox -n 's/a/b/;y/b/c/;p;d'", "a\n", "c\n");
    for action in [
        "e true",
        "s/a/b/e",
        "r none",
        "R none",
        "w /dev/null",
        "W /dev/null",
        "s/a/b/w /dev/null",
        "2{e true\n}",
    ] {
        let script = format!("sed --sandbox '{action}'");
        let out = run(&["-c", &script], b"a\n", 1);
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("sandbox"),
            "{script}: {out:?}"
        );
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn sed_posix_syntax_and_cache() {
    for script in ["0,/a/p", "1,+1p", "s/a/b/I", "T"] {
        let out = run(&["-c", &format!("sed --posix '{script}'")], b"a\n", 1);
        assert!(!out.stderr.is_empty());
    }
    ok(
        r"sed --posix 's/a\+/X/g;s/a\?/Y/g;s/a\|b/Z/g'",
        "aa a+ a? a|b\n",
        "aa X Y Z\n",
    );
    ok(r"sed --posix 's/a/\U&\L\u\l/'", "a\n", "UaLul\n");
    ok(
        r"echo aa | sed 's/a\+/X/'; echo aa | sed --posix 's/a\+/X/'; echo aa | sed 's/a\+/X/'",
        "",
        "X\naa\nX\n",
    );
}

#[test]
fn sed_locale_backreferences_and_escapes() {
    ok(
        r"LC_ALL=C sed -E 's/(é)\1/X/I;s/(a)\1/Y/I'",
        "Éé éÉ éé Aa\n",
        "Éé éÉ X Y\n",
    );
    ok(r"sed -E 's/(é)\1/X/I'", "Éé\n", "X\n");
    ok(r"sed -E 's/\x41/B/;s/\d\D\A\z/X/'", "A dDAz\n", "B X\n");
    for pat in [r"grep -E '(\d\D\x41\A\z)\1'", r"grep '\(\d\D\x41\A\z\)\1'"] {
        ok(pat, "dDx41AzdDx41Az\n", "dDx41AzdDx41Az\n");
    }
}

#[test]
fn grep_vm_scoped_flags_comments_and_named_captures() {
    for pat in [
        r"(?x) f o o (?= b a r )",
        r"f(?#skip)oo(?=bar)",
        r"f(?#skip)oo",
        r"(?<k>foo)(?=bar)",
        r"(?P<k>foo)(?=bar)",
    ] {
        ok(&format!("grep -Po '{pat}'"), "foobar\n", "foo\n");
    }
    for pat in [r"(?i:foo)(?=bar)", r"f(?i)oo(?=BAR)"] {
        ok(&format!("grep -Po '{pat}'"), "fOObar\n", "fOO\n");
    }
    ok("grep -Po '(?i:foo)(?=bar)'", "FOOBAR\nFOObar\n", "FOO\n");
    for pat in [
        r"(?<w>foo)(?P=w)(?=!)",
        r"(?P<w>foo)\k<w>(?=!)",
        r"(?<w>foo)(?P=w)",
        r"(?P<w>foo)\k<w>",
    ] {
        ok(&format!("grep -Po '{pat}'"), "foofoo!\n", "foofoo\n");
    }
}
