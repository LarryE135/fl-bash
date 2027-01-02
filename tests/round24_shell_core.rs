use std::io::{ErrorKind, Write};
use std::process::{Command, Stdio};

fn check(script: &str, code: i32, stdout: &str) {
    for external in [false, true] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
        cmd.env_remove("FLASH_SH_NO_INPROC").env("LC_ALL", "C.UTF-8");
        if external {
            cmd.env("FLASH_SH_NO_INPROC", "1");
        }
        let out = cmd.args(["-c", script, "r24"]).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(code), "{script}: {err}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), stdout, "{script}: {err}");
        if script == "hash -p . name" {
            assert!(err.contains("Is a directory"));
        }
    }
}

#[test]
fn bindings_and_traps() {
    check(
        r#"x=G; declare -n r=x; f(){ local x=L; g; echo "$x"; }; g(){ local -n s=r; s=Z; }; f; echo "$x""#,
        0,
        "L\nZ\n",
    );
    check(
        r#"x=outer; declare -n r=x; f(){ local x=local; r=changed; echo "$x:$r"; }; f; echo "$x:$r""#,
        0,
        "changed:changed\nouter:outer\n",
    );
    check(
        r#"x=outer; declare -n r=x; f(){ local x=inner; g; echo "$x"; }; g(){ local -n s=r; s+=G; }; f; echo "$r""#,
        0,
        "inner\nouterG\n",
    );
    check(
        r#"x=G; declare -n r=x; f(){ local x=L; g; }; g(){ local -n s=r; echo "$s:${!s}"; }; f"#,
        0,
        "L:x\n",
    );
    check(
        r#"x=2; declare -n r=x; f(){ local x=5; g; echo "$x"; }; g(){ local -n s=r; ((s+=3)); }; f; echo "$x""#,
        0,
        "5\n8\n",
    );
    check(
        r#"x=G; declare -n r=x; f(){ local x=L; g; echo "${x-none}"; }; g(){ local -n s=r; unset s; }; f; echo "${x-none}""#,
        0,
        "G\nG\n",
    );
    check("f(){ echo ${BASH_LINENO[0]}; }\ntrap f ERR\nfalse", 1, "3\n");
    check(
        r#"set -T; trap 'echo "${FUNCNAME[*]}"' RETURN; f(){ . /dev/null; }; f"#,
        0,
        "f\nf\n",
    );
    check(
        "echo $BASH_ARGV0; BASH_ARGV0=x; unset BASH_ARGV0; BASH_ARGV0=y; echo $0:$BASH_ARGV0",
        0,
        "r24\nx:y\n",
    );
}

#[test]
fn completion_and_hash() {
    check(
        "hash -p ./no-such-r24 name; hash -t name; type name; command -v name",
        1,
        "",
    );
    check(
        "hash -p ./Cargo.toml name; hash -t name; cd src; hash -t name",
        1,
        "./Cargo.toml\n",
    );
    check("hash -p . name", 1, "");
    check(
        "compgen -W 'app apple apt' -X '*e' ap; compgen -W 'app apple apt' -X '!*e' ap",
        0,
        "app\napt\napple\n",
    );
    check(
        "export R24_X_Y=1; compgen -e R24_X_; compgen -A export R24_X_",
        0,
        "R24_X_Y\nR24_X_Y\n",
    );
    check(
        "enable -n printf; compgen -b prin; compgen -A builtin prin",
        0,
        "printf\nprintf\n",
    );
}

#[test]
fn lists_and_locale() {
    check(r#"IFS=:; a=(hello); set -- "${a[@]@A}"; echo "$#""#, 0, "1\n");
    check(
        "RP_a=; RP_b=; IFS=; set -- ${!RP_*}; echo $#:$1; a=(a b); set -- ${!a[*]}; echo $#:$1",
        0,
        "1:RP_aRP_b\n1:0 1\n",
    );
    check(
        r#"LC_ALL=C; v=é; echo "${v//[[:alpha:]]/X}:${v#[[:alpha:]]}:${v%[[:alpha:]]}""#,
        0,
        "é:é:é\n",
    );
    check(
        r#"LC_ALL=C; v=é; echo "${v@Q}:${v@K}:${v@k}""#,
        0,
        "$'\\303\\251':$'\\303\\251':$'\\303\\251'\n",
    );
}

#[test]
fn parse_and_arithmetic() {
    check("cat <<XY\nX\\\nY\necho ok", 0, "ok\n");
    check("cat <<'XY'\nX\\\nY\nXY\n", 0, "X\\\nY\n");
    check(
        "shopt -s expand_aliases\nalias e='echo ' a=hit\ne \"a\" a",
        0,
        "a hit\n",
    );
    check("echo $(echo | )", 127, "");
    check("echo $(echo a", 2, "");
    check("echo )", 2, "");
    check(
        "i=0; ((1?i++:i=3)); echo $?:$i; ((i++ +)); echo $?:$i; ((0 && i++ +)); echo $?:$i",
        0,
        "1:1\n1:2\n1:2\n",
    );
}

#[test]
fn classes() {
    check(
        "v=a; [[ a == [[.a.]] ]] && case a in [[=a=]]) echo ${v//[[.a.]]/X};; esac",
        0,
        "X\n",
    );
    check("echo [[.C.]]argo.toml [[=C=]]argo.toml", 0, "Cargo.toml Cargo.toml\n");
    check("shopt -s failglob; echo [!]", 1, "");
    check("shopt -s nullglob; set -- [!] [ab; echo $#:$1", 0, "1:[ab\n");
    check("v=ab; echo ${v//[!]]/X}:${v#[!]]}", 0, "ab:b\n");
    check(
        "[[ — == [[:punct:]] && '　' == [[:blank:]] && ² != [[:alnum:]] && ² != [[:word:]] ]]",
        0,
        "",
    );
}

#[test]
fn script_modes() {
    for external in [false, true] {
        let mut syntax = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
        syntax.env_remove("FLASH_SH_NO_INPROC");
        if external {
            syntax.env("FLASH_SH_NO_INPROC", "1");
        }
        assert_eq!(
            syntax
                .args(["-n", "-c", "echo $(echo | )"])
                .output()
                .unwrap()
                .status
                .code(),
            Some(127)
        );
        for file in [false, true] {
            for (src, code) in [
                (
                    "test \"$BASH_ARGV0\" = \"$0\" || exit 9; BASH_ARGV0=x; test \"$0\" = x\n",
                    0,
                ),
                ("echo $(echo | )\n", 2),
            ] {
                let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
                cmd.env_remove("FLASH_SH_NO_INPROC").stderr(Stdio::piped());
                if external {
                    cmd.env("FLASH_SH_NO_INPROC", "1");
                }
                let path = std::env::temp_dir().join(format!("r24-core-{}.sh", std::process::id()));
                if file {
                    std::fs::write(&path, src).unwrap();
                    cmd.arg(&path);
                } else {
                    cmd.stdin(Stdio::piped());
                }
                let mut child = cmd.spawn().unwrap();
                if let Some(mut input) = child.stdin.take() {
                    if let Err(e) = input.write_all(src.as_bytes()) {
                        assert_eq!(e.kind(), ErrorKind::BrokenPipe);
                    }
                }
                let out = child.wait_with_output().unwrap();
                if file {
                    std::fs::remove_file(&path).unwrap();
                }
                assert_eq!(out.status.code(), Some(code), "{src}: {out:?}");
            }
        }
    }
}
