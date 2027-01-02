use std::process::Command;

fn check(script: &str, expected: &str) {
    for external in [false, true] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
        cmd.env_remove("FLASH_SH_NO_INPROC")
            .env("LC_ALL", "C.UTF-8");
        if external {
            cmd.env("FLASH_SH_NO_INPROC", "1");
        }
        let out = cmd.args(["-c", script, "r26"]).output().unwrap();
        let context = format!(
            "external={external}, script={script}, stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.status.code(), Some(0), "{context}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{context}");
        assert!(out.stderr.is_empty(), "{context}");
    }
}

#[test]
fn array_declaration_fields_follow_ifs() {
    for (setup, fields) in [
        ("unset IFS", 3),
        (r"IFS=$' \t\n'", 3),
        ("IFS=", 3),
        ("IFS=:", 1),
        ("IFS=' :'", 3),
        ("IFS=': '", 3),
        (r"IFS=$'\t'", 1),
        (r"IFS=$'\n'", 1),
    ] {
        let script = format!(
            r#"{setup}; a=(x)
set -- "${{a[@]@A}}"; echo "$#"; printf '<%s>' "$@"; echo
set -- ${{a[@]@A}}; echo "$#"; printf '<%s>' "$@"; echo"#
        );
        let line = if fields == 1 {
            "1\n<declare -a a=([0]=\"x\")>\n"
        } else {
            "3\n<declare><-a><a=([0]=\"x\")>\n"
        };
        check(&script, &line.repeat(2));
    }

    check(
        r#"IFS=:; a=([1]='a:b c' [4]=''); set -- ${a[@]@A}; printf '<%s>' "$@"
IFS=; declare -A m=([k]=x); set -- "${m[@]@A}"; echo "$#""#,
        "<declare -a a=([1]=\"a><b c\" [4]=\"\")>3\n",
    );
}

#[test]
fn malformed_array_assignments_respect_evaluation_order() {
    check(
        r#"i=0 j=2; a=(7 8)
((a[i++]=1+)) 2>/dev/null; echo "$?:$i"
((a[++i]=)) 2>/dev/null; echo "$?:$i"
((x=a[i++]=j++ +)) 2>/dev/null; echo "$?:$i:$j:${x-unset}"
((a[i++]=1?j++:5+)) 2>/dev/null; echo "$?:$i:$j"
((a[i++]=0 && j++ +)) 2>/dev/null; echo "$?:$i:$j"
((a[i++]+=j++ +)) 2>/dev/null; echo "$?:$i:$j"
((a[i++]<<=1+)) 2>/dev/null; echo "$?:$i:${a[*]}"
b=(0); i=0; ((a[b[i++]]=1+)) 2>/dev/null; echo "$?:$i""#,
        "1:0\n1:0\n1:0:3:unset\n1:0:4\n1:0:4\n1:1:5\n1:2:7 8\n1:0\n",
    );
}

#[test]
fn incomplete_conditions_keep_only_evaluated_side_effects() {
    check(
        r#"i=0 j=2
((i++ ?)) 2>/dev/null; echo "$?:$i"
((i++ ? j++)) 2>/dev/null; echo "$?:$i:$j"
i=0; ((i++ ? j++)) 2>/dev/null; echo "$?:$i:$j"
((i++ + * 2)) 2>/dev/null; echo "$?:$i"
((0 && i++ + * 2)) 2>/dev/null; echo "$?:$i"
((a[i++]=j++ ?)) 2>/dev/null; echo "$?:$i:$j:${#a[@]}"
((a[i++]=(j++ ?))) 2>/dev/null; echo "$?:$i:$j"
x='x ?'; ((x ?)) 2>/dev/null; echo "$?""#,
        "1:1\n1:2:3\n1:1:3\n1:2\n1:2\n1:2:4:0\n1:2:5\n1\n",
    );
}

#[test]
fn unicode_decimal_digits_are_word_characters() {
    check(
        r#"LC_ALL=C.UTF-8
for v in ٢ २ ４; do
    [[ $v == [[:alnum:]] && $v == [[:word:]] && $v != [[:punct:]] && $v != [[:digit:]] ]] || exit 1
done
[[ 2 == [[:digit:]] && ² != [[:alnum:]] && ② != [[:word:]] && ² == [[:punct:]] ]]"#,
        "",
    );
}

#[test]
fn next_line_is_a_control_but_not_a_space() {
    check(
        r#"LC_ALL=C.UTF-8
[[ $'\u0085' != [[:space:]] && $'\u0085' == [[:cntrl:]] ]]
echo "$?"
[[ $'\u2002' == [[:space:]] && $'\n' == [[:space:]] ]]"#,
        "0\n",
    );
}

#[test]
fn collating_symbols_can_bound_ranges() {
    check(
        r#"[[ b == [[.a.]-[.c.]] && b == [[.a.]-c] && b == [a-[.c.]] ]] || exit 1
[[ - != [[.a.]-[.c.]] && b != [[.c.]-[.a.]] && b != [[=a=]-c] ]] || exit 2
for v in a b c d '-'; do case $v in [[.a.]-[.c.]]) printf %s "$v";; esac; done; echo
v=bac; echo "${v#[[.a.]-[.c.]]}:${v%[a-[.c.]]}:${v//[[.a.]-c]/X}"
echo [[.B.]-[.D.]]argo.toml [[.B.]-D]argo.toml [B-[.D.]]argo.toml"#,
        "abc\nac:ba:XXX\nCargo.toml Cargo.toml Cargo.toml\n",
    );
}

#[test]
fn array_key_value_quoting_uses_the_shell_locale() {
    check(
        r#"LC_ALL=C; a=($'\xc3\xa9'); echo "${a[@]@K}"
echo "${a[*]@A}"
a=($'\xe2\x82\xac' plain); echo "${a[*]@K}"
declare -A m=([$'\xc3\xa9']=$'\xc3\xa9'); printf '<%s>\n' "${m[@]@K}"
LC_ALL=C.UTF-8; a=(é); echo "${a[@]@K}""#,
        r#"0 $'\303\251'
declare -a a=([0]=$'\303\251')
0 $'\342\202\254' 1 "plain"
<$'\303\251' $'\303\251' >
0 "é"
"#,
    );
}

#[test]
fn declared_and_initialized_empty_arrays_have_distinct_attributes() {
    check(
        r#"declare -a a; declare -A m; declare -ai nums
echo "${a[@]@a}:${a[*]@a}:${m[@]@a}:${m[*]@a}:${nums[@]@a}"
a=(); m=(); set -- "${a[@]@a}" "${m[@]@a}"; echo "$#"
a=(x y); m=([k]=v); set -- "${a[@]@a}" "${m[@]@a}"; echo "$#:$*""#,
        "a:a:A:A:ai\n0\n3:a a A\n",
    );
}
