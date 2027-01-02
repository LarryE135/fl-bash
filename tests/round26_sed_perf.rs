//! Round 26 sed boundary and CSV fast path regressions.
use std::io::{ErrorKind, Write};
use std::process::{Command, Stdio};

const UTF8: &str = "C.UTF-8";

#[track_caller]
fn check(locale: &str, script: &str, input: &[u8], expected: &[u8]) {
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
        ] {
            cmd.env_remove(key);
        }
        if external {
            cmd.env("FLASH_SH_NO_INPROC", "1");
        }
        let mut child = cmd
            .env("LC_ALL", locale)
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
        let ctx = format!("{script} locale={locale} external={external}");
        assert_eq!(out.status.code(), Some(0), "{ctx} {out:?}");
        assert!(out.stderr.is_empty(), "{ctx} {out:?}");
        assert_eq!(out.stdout, expected, "{ctx}");
    }
}

#[test]
fn sed_boundaries_in_streams_and_files() {
    let input = b"a\xffb\n\xffx\n\xc3\xa9\xffx\n!\xff!x\na\x80b\nz\xff";
    let utf8 = b"_a\xffb_\n_\xffx_\n_\xc3\xa9\xffx_\n!_\xff_!_x_\n_a_\x80_b_\n_z\xff_";
    let bytes = b"_a_\xff_b_\n\xff_x_\n\xc3\xa9\xff_x_\n!\xff!_x_\n_a_\x80_b_\n_z_\xff";
    let file = std::env::current_exe()
        .unwrap()
        .with_file_name(format!("flash-sed-r26-{}", std::process::id()));
    std::fs::write(&file, input).unwrap();
    let name = file
        .to_str()
        .unwrap()
        .replace('\\', "/")
        .replace('\'', "'\\''");
    for (loc, expected) in [(UTF8, &utf8[..]), ("C", &bytes[..])] {
        for script in [
            r"sed -E 's/\b/_/g'",
            r"sed -u 's/\b/_/g'",
            r"sed -En 's/\b/_/gp'",
        ] {
            check(loc, script, input, expected);
            check(loc, &format!("{script} '{name}'"), b"", expected);
        }
    }
    std::fs::remove_file(file).unwrap();
    check(
        UTF8,
        r"printf 'a\377b\n' | sed -E 's/\b/_/g'",
        b"",
        b"_a\xffb_\n",
    );
}

#[test]
fn sed_malformed_assertions_preserve_offsets_and_word_direction() {
    check(UTF8, r"sed -E 's/\B/_/g'", b"a\xffb\n", b"a_\xff_b\n");
    check(UTF8, r"sed -E 's/\</_/g'", b"!\xffb\n", b"!_\xffb\n");
    check(UTF8, r"sed -E 's/\>/_/g'", b"a\xff!\n", b"a\xff_!\n");
    check(UTF8, r"sed -n '/\bb/p'", b"\xffb\n!b\n", b"!b\n");
    check(
        UTF8,
        r"sed -E 's/\b(b)/<\1>/g'",
        b"\xffb b\n",
        b"\xffb <b>\n",
    );
    check(
        UTF8,
        r"sed -zE 'N;s/\b/_/gM'",
        b"a\xffb\0\xffx\0",
        b"_a\xffb_\0_\xffx_\0",
    );
}

#[test]
fn sed_delimited_captures_agree_with_interpreter() {
    let rows = b"1,blue,2,x\n5,red,4z,y\n7,,3,z\n8,\xc3\xa9,7,\n0,r,9,end";
    let out = b"blue:1:2 x\n5,red,4z,y\n7,,3,z\n\xc3\xa9:8:7 \nr:0:9 end";
    for cmd in ["sed -E", "sed -uE"] {
        let script = format!(r"{cmd} 's/^([0-9]+),([^,]+),([0-9]+),/\2:\1:\3 /'");
        for loc in ["C", UTF8] {
            check(loc, &script, rows, out);
        }
        check(UTF8, &script, b"1,\xff,2,x\n", b"1,\xff,2,x\n");
        check("C", &script, b"1,\xff,2,x\n", b"\xff:1:2 x\n");
        check(
            UTF8,
            &format!(r"{cmd} 's/^([a-c]+):([A-Z]+),/[\2|\1|&]/g'"),
            b"abc:X,0\nd:Z,1\n",
            b"[X|abc|abc:X,]0\nd:Z,1\n",
        );
    }
}

#[test]
fn grep_ranges_stay_inside_each_record() {
    let input = b"group11,543,OK\ngroup15,498,OK\ngroup23,583,\nOK\ngroup23,999,OK";
    for grep in ["grep", "grep --line-buffered"] {
        let cmd = format!(r"{grep} -E 'group(1[0-9]|23),[5-9][0-9]{{2}},OK'");
        check("C", &cmd, input, b"group11,543,OK\ngroup23,999,OK\n");
        check(
            UTF8,
            &format!("{grep} -Ec '^x[0-9]$'"),
            b"x1\0x2\nx3\0",
            b"3\n",
        );
        check(
            "C",
            &format!("{grep} -E 'a[\t- ]b'"),
            b"a\nb\na b\n",
            b"a b\n",
        );
    }
}

#[test]
fn awk_compound_field_filters_agree_with_interpreter() {
    let rows = b"1,a,801,OK\n2,b,800,OK\n3,,802,ERR\n4,x,8.1e2,OK\n5,y,901\n6,large-key,803,OK";
    for prefix in ["", "0{} "] {
        for cond in [r#"$3>800 && $4=="OK""#, r#""OK"==$4 && 800<$3"#] {
            let script = format!("awk -F, '{prefix}{cond}{{print $1,$2}}'");
            check("C", &script, rows, b"1 a\n4 x\n6 large-key\n");
        }
        let script = format!(r#"awk -F, '{prefix}$1!="x" && $2<1{{print $1}}'"#);
        check(UTF8, &script, b"k,-1\nx,0\nz\nm,3\n", b"k\nz\n");
    }
}

#[test]
fn awk_grouped_sums_keep_raw_keys_and_numeric_prefixes() {
    for prefix in ["", "0{} "] {
        let script = format!(
            r#"awk -F, '{prefix}{{tot[$2]+=$3}} END{{for (k in tot) print k,tot[k]}}' | sort"#
        );
        let rows = b"1,s,10\n2,s,-2\n3,long-group,1.5e2\n4,long-group,9\xff\n5,k\n6,s,07";
        check("C", &script, rows, b"k 0\nlong-group 159\ns 15\n");
        let script = format!(r#"awk -F, '{prefix}{{tot[$2]+=$3}} END{{print length(tot)}}'"#);
        check(UTF8, &script, b"1,\x80,1\n2,\xf4\x8f\xbe\x80,2\n", b"2\n");
    }
}

#[test]
fn awk_reversed_columns_and_empty_keys_agree_with_interpreter() {
    let rows = b"7,unused,foo\n2,12345678,bar\n4,123456789,foo\n3,,\n1\n";
    for prefix in ["", "0{} "] {
        let script = format!(
            r#"awk -F, '{prefix}{{a[$3]-=$1}} END{{print a["foo"],a["bar"],a[""],NR,FNR,$0}}'"#
        );
        check("C", &script, rows, b"-11 -2 -4 5 5 1\n");
    }
}

#[test]
fn grep_range_matches_across_read_buffers() {
    let mut input = vec![b'x'; 256 * 1024 - 3];
    input.extend_from_slice(b"group12,900,OK\ngroup23,510,OK\n");
    for grep in ["grep", "grep --line-buffered"] {
        let script = format!(r"{grep} -Ec 'group(1[0-9]|23),[5-9][0-9]{{2}},OK'");
        check("C", &script, &input, b"2\n");
    }
}
