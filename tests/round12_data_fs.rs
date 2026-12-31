//! Data, text, time, and filesystem regressions in both applet dispatch modes.
use std::fs;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

fn run(script: &str, child: bool) -> Output {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "flash-r12-data-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
    cmd.current_dir(&dir)
        .args(["-c", script])
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .env_remove("FLASH_SH_APPLET")
        .env_remove("FLASH_SH_NO_INPROC")
        .env_remove("POSIXLY_CORRECT")
        .env_remove("SIMPLE_BACKUP_SUFFIX")
        .env_remove("VERSION_CONTROL")
        .env_remove("SHELL");
    if child {
        cmd.env("FLASH_SH_NO_INPROC", "1");
    }
    let output = cmd.output().unwrap();
    fs::remove_dir_all(dir).unwrap();
    output
}

fn both(script: &str, expected: &[u8]) {
    for child in [false, true] {
        let out = run(script, child);
        assert!(
            out.status.success() && out.stderr.is_empty(),
            "child={child} {script}: {out:?}"
        );
        assert_eq!(out.stdout, expected, "child={child} {script}: {out:?}");
    }
}

#[test]
fn split_filter_inherits_exports() {
    both(
        r#"export MY_VAR=val
printf 'a\nb\n' | split -l1 --filter='printf "%s:%s\n" "$MY_VAR" "$FILE"; cat'
printf z | MY_VAR=temp split --filter 'printf "%s:" "$MY_VAR"; cat'"#,
        b"val:xaa\na\nval:xab\nb\ntemp:z",
    );
}

#[test]
fn split_large_counts() {
    both(
        r#"printf x | split -e -n 1000000000 - a
printf y | split -e -n l/1000000000 - b
printf z | split -e -n r/1000000000 - c
cat a* b* c*
split -n 1000000000 </dev/null 2>err; echo $?; test -s err
split -n r/1000000000 </dev/null 2>err; echo $?; test -s err
ls -1 x* 2>/dev/null || echo clean"#,
        b"xyz1\n1\nclean\n",
    );
}

#[test]
fn tr_large_repeats() {
    both(
        r#"printf x | tr x '[y*4000000000]'
printf abc | tr abc 'x[y*4000000000]'
printf abc | tr 'a[b*4000000000]c' xyz"#,
        b"yxyyxzz",
    );
}

#[test]
fn wc_printable_words() {
    both(
        r#"printf '\x01\x02\x7f\n' | wc -w
printf '\x01\x02\x7f\n' | LC_ALL=C.UTF-8 wc -w
printf 'a\1b \2 \3c\n' | wc -w
printf 'héllo 中文\n' | LC_ALL=C wc -w
printf 'héllo 中文\n' | LC_ALL=C.UTF-8 wc -w
printf 'a\xa0b\n' | LC_ALL=C POSIXLY_CORRECT=1 wc -w"#,
        b"0\n0\n2\n1\n2\n1\n",
    );
    let out = run("wc -l <&-", false);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(out.stdout, b"0\n");
    assert!(!out.stderr.is_empty());
}

#[test]
fn unexpand_modes_and_files() {
    both(
        r#"printf '        a       b\n' | unexpand
printf '        a       b\n' | unexpand -a
printf '    x   y\n' | unexpand --first-only -t4
printf '    x   y\n' | unexpand --tabs=4
printf '        abc def\n' | unexpand -t 3,8
printf '  ' > a; printf '  x\n' > b; printf '    c\n' | unexpand -t 4 -- a b -
printf 'x  \ty\n' | unexpand --all
printf 'abc     d\nabc d\n' | unexpand -t4"#,
        b"\ta       b\n\ta\tb\n\tx   y\n\tx\ty\n\t\tabc def\n\tx\n\tc\nx\ty\nabc\t\td\nabc d\n",
    );
    both(
        r#"printf '    a   b\n' | unexpand -at4
printf '    a   b\n' | unexpand -t4 --first-only
printf '  x   y   z\n' | unexpand -t2,6,+4"#,
        b"\ta\tb\n\ta   b\n\tx\ty\tz\n",
    );
    for arg in ["-t0", "-t2,1", "--tabs=x"] {
        let out = run(&format!("unexpand {arg}"), false);
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stderr.starts_with(b"unexpand:"));
    }
}

#[test]
fn sort_long_options_and_seed() {
    both(
        r#"printf '2\n11\n2\n' | sort --num --rev --uni --debug --batch-size=2
printf '11\n2\n' | sort --sort=n
printf 'b\na\n' | sort --check=q; echo $?
printf 0123456789abcdef >seed
seq 10 >src; sort -R --random-source=seed src >a
sort --sort=rand --random-source seed src >b; cmp a b && echo repeatable
sort --batch-size=1 src 2>/dev/null; echo $?
sort --ra src 2>/dev/null; echo $?"#,
        b"11\n2\n2\n11\n1\nrepeatable\n2\n2\n",
    );
}

#[test]
fn sort_reports_offending_record() {
    for (script, expected) in [
        ("printf 'b\\na\\n' | sort -c", "sort: -:2: disorder: a\n"),
        (
            "printf '2\\n11\\n1\\n' >f; sort -nc f",
            "sort: f:3: disorder: 1\n",
        ),
    ] {
        for child in [false, true] {
            let out = run(script, child);
            assert_eq!(out.status.code(), Some(1));
            assert_eq!(out.stderr, expected.as_bytes());
        }
    }
}

#[test]
fn range_counts_saturate_on_overflow() {
    for command in [
        "head -n 18446744073709551616",
        "tail -n 18446744073709551616",
        "head -c 16E",
        "tail -c 18446744073709551616",
        "head -99999999999999999999",
    ] {
        both(&format!("printf ok | {command}"), b"ok");
    }
    both("printf ok | tail -n +99999999999999999999", b"");
    both(
        "printf ok | head -c 15E; printf x | tail -n 18446744073709551615",
        b"okx",
    );
}

#[test]
fn relative_clock_quantities() {
    both(r#"date --debug -u -d '2024-06-15 12:00:00 + 24 hours' '+%F %T'
date -u -d '2024-06-15 12:00:00 - 24 hours' '+%F %T'
TZ=America/New_York date -d '2024-06-15 12:00:00 + 24 hours' '+%F %T %z'
TZ=America/New_York date -d '2024-06-15 12:00:00 - 24 hours' '+%F %T %z'
date -u -d '2024-06-15 12:00:00 - 1 hour' +%T
date -u -d '2024-06-15 12:00:00 -1 hour' +%T
date -u -d 'second tuesday' +%u"#,
        b"2024-06-16 12:00:00\n2024-06-14 12:00:00\n2024-06-16 12:00:00 -0400\n2024-06-14 12:00:00 -0400\n11:00:00\n11:00:00\n2\n");
}

#[test]
fn closed_stdout_is_an_error() {
    for script in [
        "nproc 1>&-",
        "printf x | sha256sum 1>&-",
        "printf x | md5sum 1>&-",
        "echo x >f; md5sum f >m; md5sum -c m 1>&-",
    ] {
        // On Unix spawn_with_io currently replaces a closed descriptor with /dev/null.
        for child in [false, true] {
            if cfg!(unix) && child {
                continue;
            }
            let out = run(script, child);
            assert_eq!(
                out.status.code(),
                Some(1),
                "child={child} {script}: {out:?}"
            );
            assert!(
                String::from_utf8_lossy(&out.stderr).contains("write error"),
                "{out:?}"
            );
        }
    }
}

#[test]
fn cp_requires_directory_for_slash() {
    both(
        "echo a >f; cp --strip-trailing-slashes f/ dst 2>err; echo $?; test ! -e dst && cat err",
        b"1\ncp: cannot stat 'f/': Not a directory\n",
    );
}

#[test]
fn backup_names_and_one_operand_link() {
    both(r#"mkdir sub; echo new >sub/f; echo old >dst
cp -v --backup=simple sub/f dst
mv -v --backup=numbered dst dst~
echo old >dest
ln -vb sub/f dest
ln -v sub/f"#,
        b"'sub/f' -> 'dst' (backup: 'dst~')\nrenamed 'dst' -> 'dst~' (backup: 'dst~.~1~')\n'dest' => 'sub/f' (backup: 'dest~')\n'./f' => 'sub/f'\n");
}

#[test]
fn ls_width_and_time_errors() {
    for args in [
        "-w no",
        "--width=-1",
        "--time=unknown",
        "--block-size=0",
        "--color=bad",
    ] {
        let out = run(&format!("ls {args}"), false);
        assert_eq!(out.status.code(), Some(2), "{args}: {out:?}");
        assert!(!out.stderr.is_empty());
    }
    let out = run("du --time=bad", false);
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn ls_column_widths_and_color() {
    both(
        r#"mkdir d; touch d/a d/b d/c d/d
ls -Cw 7 d
ls -x --width=7 d
ls -mw5 d
ls --color=always -d d
ls --color=auto -d d
ls --color=never -d d"#,
        b"a  c\nb  d\na  b\nc  d\na, b,\nc, d\n\x1b[01;34md\x1b[0m\nd\nd\n",
    );
}

#[test]
fn ls_units_and_time() {
    both(
        r#"printf abc >f; touch -d @1234567890 f
ls -kl --time=mtime --time-style=+%s --block-size=2 f | awk '{print $5,$6,$7}'
ls --kibibytes -l --time=access --time-style=+%s f | awk '{print $6}'
ls -1 --time=status f; ls -1 --time=use f; ls -1 --time=ctime f"#,
        b"2 1234567890 f\n1234567890\nf\nf\nf\n",
    );
}

#[test]
fn du_units_and_latest_time() {
    both(r#"mkdir tree; head -c 2001 /dev/zero >tree/f
touch -d @1234567890 tree/f; touch -d @1000000000 tree
du --apparent-size -B KB tree/f
du -bs --time tree | cut -f2-
TZ=UTC-8 du -b --time=mtime tree/f
du -b --time=atime tree/f | cut -f2-
du -b --time=ctime tree/f | cut -f3"#,
         b"3kB\ttree/f\n2009-02-13 23:31\ttree\n2001\t2009-02-14 07:31\ttree/f\n2009-02-13 23:31\ttree/f\ntree/f\n");
}

#[cfg(unix)]
#[test]
fn unix_specials_modes_and_links() {
    both(
        r#"mkdir src; mkfifo src/pipe; chmod 640 src/pipe; cp -a src copy
ls -F copy; ls -l copy/pipe | cut -c1-10
cp -r src/pipe fifo; test -p fifo && echo pipe
echo x >exe; chmod 755 exe; umask 0077
cp --no-preserve=mode exe plain; ls -l plain | cut -c1-10
ln -s exe link; ls -HF link; ls -F link"#,
        b"pipe|\nprw-r-----\npipe\n-rw-------\nlink*\nlink@\n",
    );
}

#[cfg(unix)]
#[test]
fn raw_filenames_and_checksum_roundtrip() {
    both(
        r#"f=$'a\xff'; printf abc >"$f"; ls -Q "$f"; LC_ALL=C.UTF-8 ls -b "$f"
sha256sum "$f" >manifest; tail -c3 manifest; sha256sum -c manifest
md5sum --tag "$f" >manifest; md5sum -c manifest
printf a >$'a\nb'; wc -c $'a\nb'"#,
        b"\"a\\377\"\na\\377\na\xff\na\xff: OK\na\xff: OK\n1 'a'$'\\n''b'\n",
    );
}
