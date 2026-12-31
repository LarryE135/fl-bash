//! Wave R10-2A filesystem, text, and option parsing regressions.
use std::fs;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

const EXE: &str = env!("CARGO_BIN_EXE_flash-sh");

fn run(script: &str, child: bool) -> Output {
    static ID: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "flash-r10-fs-{}-{}",
        std::process::id(),
        ID.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    let mut command = Command::new(EXE);
    command
        .current_dir(&dir)
        .args(["-c", script])
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .env("TMPDIR", "dA")
        .env_remove("OMP_NUM_THREADS")
        .env_remove("OMP_THREAD_LIMIT")
        .env_remove("SHELL")
        .env_remove("FLASH_SH_APPLET")
        .env_remove("FLASH_SH_NO_INPROC");
    if child {
        command.env("FLASH_SH_NO_INPROC", "1");
    }
    let out = command.output().unwrap();
    fs::remove_dir_all(dir).unwrap();
    out
}

fn both(script: &str, expected: &[u8]) {
    for child in [false, true] {
        let out = run(script, child);
        assert!(
            out.status.success() && out.stderr.is_empty(),
            "{child} {script}: {out:?}"
        );
        assert_eq!(out.stdout, expected, "{child} {script}");
    }
}

#[test]
fn mktemp_prints_the_created_path() {
    both(
        r#"mkdir dA dB
p=$(mktemp) && test -f "$p" && case "$p" in dA/*) echo relative;; esac
export TEMP="$PWD/dB"
p=$(mktemp) && test -f "$p" && echo exists"#,
        b"relative\nexists\n",
    );
    #[cfg(windows)]
    both(
        r#"mkdir dA dB; export TEMP="$PWD/dB"
p=$(mktemp); test "$p" -ef "dB/$(basename "$p")" && echo match"#,
        b"match\n",
    );
}

#[test]
fn quiet_mktemp_still_diagnoses_invalid_template() {
    for child in [false, true] {
        let out = run("mktemp -q xxXX", child);
        assert_eq!(out.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&out.stderr).contains("too few X's in template"));
    }
    both("mktemp -q missing/tmp.XXXX; echo $?", b"1\n");
}

#[test]
fn tac_multiline_anchors() {
    both(
        r#"printf 'foo1\nbar\nfoo2\n' | tac -r -s '^foo'
printf 'xfoo1\nfoo2\n' | tac -r -s '^foo'
printf 'afoo\nbfoo\nc' | tac -r -s 'foo$'
printf 'one\n\ntwo\n\nthree\n' | tac -r -s '^$'"#,
        b"2\n1\nbar\nfoofoo2\nxfoo1\nfoo\nc\nbfooafoo\nthree\n\ntwo\none\n",
    );
}

#[test]
fn join_whole_nul_record() {
    both(
        r#"printf 'a\n1\0b\n2\0' >a
printf 'a\n2\0b\n2\0' >b
join -z -t '' a b"#,
        b"b\n2\0",
    );
}

#[test]
fn tee_closed_output_policy() {
    // Unix spawn_with_io currently substitutes /dev/null for a closed
    // descriptor before a standalone applet can observe it.
    for child in [false, true]
        .into_iter()
        .filter(|&child| !child || cfg!(windows))
    {
        for option in [
            "",
            "-p",
            "--output-error=warn",
            "--output-error=exit",
            "--output-error=exit-nopipe",
        ] {
            let script = format!("printf data | tee {option} file >&-; echo $?; cat file");
            let out = run(&script, child);
            assert_eq!(
                out.stderr, b"tee: standard output: Bad file descriptor\n",
                "{child} {option} {out:?}"
            );
            let expected: &[u8] = if option.contains("exit") {
                b"1\n"
            } else {
                b"1\ndata"
            };
            assert_eq!(out.stdout, expected);
        }
    }
}

#[test]
fn fold_adjusts_controls_before_wrap() {
    both(
        r#"printf '\t\r2\n' | fold -w 1
printf '\t\ba\n' | fold -w 7
printf '\t\b\r1\n' | fold -w 1"#,
        b"\t\r2\n\t\x08\na\n\t\n\x08\r1\n",
    );
}

#[test]
fn single_operand_ln_and_slash_terminated_mv_are_safe() {
    both(r#"mkdir src; printf data >src/a
ln -T src/a 2>err; echo $?; test ! -e a && cat err
mv --strip-trailing-slashes src/a/ b 2>err; echo $?; test ! -e b && cat err
cat src/a"#, b"1\nln: missing destination file operand after 'src/a'\n1\nmv: cannot move 'src/a/': Not a directory\ndata");
}

#[test]
fn copy_attributes_and_preservation_order() {
    both(
        r#"printf data >src; printf keep >dst; touch -d @1234567890 src
cp -p --attributes-only src dst && cat dst && date -u -r dst +%s
cp --attributes-only src blank && test ! -s blank && echo empty
cp -a --no-preserve=mode,ownership,timestamps,context,links,xattr src normal
test src -ot normal && cat normal
cp --no-preserve=all --preserve=timestamps src copy && date -u -r copy +%s
mkdir sdir && printf x >sdir/f && cp -r --strip-trailing-slashes sdir/ dcopy && cat dcopy/f
cp --strip-trailing-slashes src/ bad 2>err; echo $?; test ! -e bad && cat err
cp --no-preserve=unknown src bad 2>/dev/null; echo $?"#,
        b"keep1234567890\nempty\ndata1234567890\nx1\ncp: cannot stat 'src/': Not a directory\n1\n",
    );
}

#[test]
fn link_options_and_preserve_root_all() {
    both(
        r#"mkdir d; echo text >src
ln -L --physical src d/a && ln -P --logical src d/b && cat d/a d/b
rm -r --preserve-root=all d && test ! -e d && cat src"#,
        b"text\ntext\ntext\n",
    );
}

#[test]
fn split_filter_gets_chunk_name_data_and_status() {
    both(
        r#"seq 1 10 | split -l 4 -d --filter='wc -l > "$FILE.cnt"' - out_
cat out_00.cnt out_01.cnt out_02.cnt
printf 'a\0bc' | split -b2 --filter 'cat > "$FILE.bin"'
cat xaa.bin xab.bin; test ! -e xaa"#,
        b"4\n4\n2\na\0bc",
    );
    for child in [false, true] {
        let out = run("printf data | split --filter='exit 7'", child);
        assert_eq!(out.status.code(), Some(7), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("FILE=xaa"));
    }
}

#[test]
fn split_filter_chunk_modes() {
    both(
        r#"printf x | split -e -n3 --filter='echo "$FILE"; cat'
printf 'A\nB\nC\n' | split -u -n r/2 --filter='cat > "$FILE.rr"'
cat xaa.rr xab.rr
printf 'abc\nq\n' | split -C2 --filter='cat'
printf x | split -n l/2 --filter='echo "$FILE"; cat'"#,
        b"xaa\nxA\nC\nB\nabc\nq\nxaa\nxxab\n",
    );
}

#[test]
fn split_separator_suffixes_and_verbose() {
    both(
        r#"printf 'a\0b\0' | split -ul1 -t '\0' -a 0 --numeric-suffixes= --verbose
cat x00 x01
printf 'c' | split --unbuffered --suffix-length=0 --hex-suffixes= - y; cat y00
printf 'x' | split -t '' 2>err; echo $?; cat err"#,
        b"creating file 'x00'\ncreating file 'x01'\na\0b\0c1\nsplit: empty record separator\n",
    );
}

#[test]
fn yes_and_tr_option_boundaries() {
    both(
        r#"yes a -x 2>/dev/null | head -1; echo "${PIPESTATUS[0]}"
yes -- a -x | head -1
printf x | tr x '\' 2>err; cat err
printf x | tr x '\\'"#,
        b"1\na -x\n\\tr: warning: an unescaped backslash at end of string is not portable\n\\",
    );
}

#[test]
fn nproc_env_numbers_differ_from_cli() {
    both(
        r#"OMP_NUM_THREADS=6 OMP_THREAD_LIMIT=+2 nproc --ignore=' +1'
OMP_NUM_THREADS=8 OMP_THREAD_LIMIT=' 3 ' nproc --ignore ' +1'
a=$(nproc); b=$(OMP_NUM_THREADS=+123456 nproc); test "$a" = "$b" && echo ignored"#,
        b"5\n2\nignored\n",
    );
}

#[test]
fn numeric_options_accept_whitespace_and_plus() {
    both(
        r#"printf 'a\nb\n' | nl -w ' +1' -v ' +2' -i ' +2' -l ' +1' -s:
printf ab | fold -w ' +1'; echo
printf 'a xx\nb xy\n' | uniq -f ' +1' -s ' +0' -w ' +1'
printf 'k x\n' >a; join -1 ' +1' -2 ' +1' a a; join -j ' +1' a a
shuf -n ' +1' -e only
printf abc | od -An -tx1 -w' +1' -j ' +1' -N ' +1'
printf abc | split -b ' +1' -a ' +1'; cat xa xb xc
printf q | split -C ' +1'; cat xaa
printf z | split -l ' +1'; cat xaa"#,
        b"2:a\n4:b\na\nb\na xx\nk x x\nk x x\nonly\n 62\nabcqz",
    );
}

#[test]
fn od_traditional_and_positional_offsets() {
    both(r#"printf abcdefghijkl >f
od --traditional -An -tx1 f +10.
od -x f 10
od --traditional -tx1 f +10 +20
od --traditional -An -tx1 +2 <f"#,
        b" 6b 6c\n0000010 6a69 6c6b\n0000014\n0000010 (0000020) 69 6a 6b 6c\n0000014 (0000024)\n 63 64 65 66 67 68 69 6a 6b 6c\n");
}

#[test]
fn od_traditional_file_offset_requires_plus() {
    both(
        r#"printf abcdef >f
od --traditional -An -tx1 f +4
od --traditional -An -tx1 4. <f
od --traditional -An -tx1 +4 <f"#,
        b" 65 66\n 65 66\n 65 66\n",
    );
    for child in [false, true] {
        let out = run("printf abcdef >f; od --traditional f 4.", child);
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        assert_eq!(out.stderr, b"od: extra operand '4.'\nod: compatibility mode supports at most one file\nTry 'od --help' for more information.\n");
    }
}

#[cfg(target_arch = "x86_64")]
#[test]
fn od_x87_keeps_extended_precision_and_ignores_padding() {
    both(
        r#"printf '\0\0\0\0\0\0\0\0\0\0abcdef\1\0\0\0\0\0\0\200\377\077abcdef' | od -An -tfL"#,
        b"                             0\n         1.0000000000000000001\n",
    );
}

#[test]
fn clock_offset_and_relative_date_compatibility() {
    both(
        r#"touch -d '2020-01-01 00:00:00 +2 days 3 hours' f && date -u -r f '+%F %T'
date -u -d '2024-01-01 + 1 week' +%F
date -u -d '2024-01-10 12:00:00 -15 minutes' '+%F %T'"#,
        b"2020-01-02 01:00:00\n2024-01-08\n2024-01-10 11:45:00\n",
    );
}

#[cfg(unix)]
#[test]
fn unix_raw_names_and_logical_links() {
    both(r#"mkdir src; name=$'a\xff'; printf body >"src/$name"
ls -1 src; cp -r src copy; mv "copy/$name" copy/new
ln -s "src/$name" ref; ln -P ref physical; ln -L ref logical
test -L physical && test ! -L logical && cat logical
readlink ref; realpath --relative-to=. ref
du -ab src | head -1
rm -rv src"#, b"a\xff\nbodysrc/a\xff\nsrc/a\xff\n4\tsrc/a\xff\nremoved 'src/a\xff'\nremoved directory 'src'\n");
}

#[cfg(unix)]
#[test]
fn unix_special_files() {
    both(
        "mkfifo fifo; ls -ld fifo | cut -c1; ls -ld /dev/null | cut -c1",
        b"p\nc\n",
    );
}
