//! GNU filesystem, text, and Windows argument compatibility.
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

fn run(script: &str, child: bool, setup: impl FnOnce(&Path)) -> Output {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "flash-r13-fs-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    setup(&dir);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
    cmd.current_dir(&dir)
        .args(["-c", script])
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .env_remove("FLASH_SH_APPLET")
        .env_remove("FLASH_SH_NO_INPROC")
        .env_remove("POSIXLY_CORRECT")
        .env_remove("SHELL");
    if child {
        cmd.env("FLASH_SH_NO_INPROC", "1");
    }
    let output = cmd.output().unwrap();
    fs::remove_dir_all(&dir).unwrap();
    output
}

fn both_with(script: &str, expected: &str, setup: impl Fn(&Path)) {
    for child in [false, true] {
        let out = run(script, child, &setup);
        assert!(
            out.status.success() && out.stderr.is_empty(),
            "child={child} {script}: {out:?}"
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            expected,
            "child={child} {script}"
        );
    }
}

fn both(script: &str, expected: &str) {
    both_with(script, expected, |_| {});
}

#[cfg(windows)]
#[test]
fn batch_arguments_preserve_backslashes() {
    for ext in ["bat", "cmd"] {
        let out = run(
            &format!(r#"./args.{ext} 'trail\' 'a\\' 'two words\' 'a\"b' '%PATH%'"#),
            false,
            |dir| {
                fs::write(
                    dir.join(format!("args.{ext}")),
                    b"@echo off\r\necho [%~1][%~2][%~3][%~4][%~5]\r\n",
                )
                .unwrap();
            },
        );
        assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim_end(),
            r#"[trail\][a\\][two words\][a\""b][%PATH%]"#
        );
    }
}

#[cfg(windows)]
#[test]
fn find_change_time_is_neither_creation_nor_modification() {
    use std::os::windows::fs::FileTimesExt;
    use std::time::{Duration, UNIX_EPOCH};
    both_with(
        r#"find t -type f -cnewer ref | sort
find t -type f -ctime +100
find t -type f -newercm ref | sort
find ref -newermc t/a.txt
find t -type f -cmin +144000"#,
        "t/a.txt\nt/b.txt\nt/c.txt\nt/a.txt\nt/b.txt\nt/c.txt\n",
        |dir| {
            fs::create_dir(dir.join("t")).unwrap();
            for (name, secs) in [
                ("ref", 1_600_000_000),
                ("t/a.txt", 1_200_000_000),
                ("t/b.txt", 2_000_000_000),
                ("t/c.txt", 1_300_000_000),
            ] {
                let times = fs::FileTimes::new()
                    .set_created(UNIX_EPOCH + Duration::from_secs(1_100_000_000))
                    .set_modified(UNIX_EPOCH + Duration::from_secs(secs));
                fs::File::create(dir.join(name))
                    .unwrap()
                    .set_times(times)
                    .unwrap();
            }
        },
    );
}

#[cfg(windows)]
#[test]
fn find_directory_size_matches_child_entry() {
    both_with(
        r#"find many -type d -size +0c
find . -maxdepth 1 -name many -size +0c
find many -size 0 | sort
find many -type f -size 1c | wc -l"#,
        "many\nmany/sub\n80\n",
        |dir| {
            fs::create_dir_all(dir.join("many/sub")).unwrap();
            for i in 0..80 {
                fs::write(dir.join(format!("many/file-{i}")), b"x").unwrap();
            }
        },
    );
}

#[test]
fn du_block_size_suffixes() {
    both_with(
        r#"for u in KB kB mB GB TB PB EB; do du --apparent-size --block-size="$u" f; done
for u in k K m g t p e; do du --apparent-size -B "$u" f; done
for u in kiB KiB kib MiB GiB TiB PiB EiB 1kiB; do du --apparent-size -B"$u" f; done"#,
        concat!(
            "5kB\tf\n5kB\tf\n1MB\tf\n1GB\tf\n1TB\tf\n1PB\tf\n1EB\tf\n",
            "4K\tf\n4K\tf\n1M\tf\n1G\tf\n1T\tf\n1P\tf\n1E\tf\n",
            "4KiB\tf\n4KiB\tf\n4KiB\tf\n1MiB\tf\n1GiB\tf\n1TiB\tf\n1PiB\tf\n1EiB\tf\n4\tf\n"
        ),
        |dir| fs::write(dir.join("f"), [0; 4096]).unwrap(),
    );
}

#[test]
fn sort_general_rounds_to_even_at_64_significant_bits() {
    both(
        r#"printf '10000000000000000000000000000000000000001\n1e40\n' | sort -gs
printf '18446744073709551617\n18446744073709551616\n18446744073709551620\n18446744073709551619\n18446744073709551618\n' | sort -gu
printf '0x1.0000000000000001p0\n1\n1.0000000000000000001\n0x1.0000000000000002p0\n' | sort -gu"#,
        concat!(
            "10000000000000000000000000000000000000001\n1e40\n",
            "18446744073709551617\n18446744073709551618\n18446744073709551620\n",
            "0x1.0000000000000001p0\n1.0000000000000000001\n"
        ),
    );
}

#[test]
fn sort_general_extended_exponents_and_subnormals() {
    both(
        r#"printf '%s\n' -nan nan inf | sort -gu
printf 'inf\n1e4933\n1e4932\n0x1p16384\n0x1p16383\n1e400\n0x1p1025\n0x1p1024\n1e-4951\n0\n0x1p-16446\n0x1p-16445\n4e-4951\n-1e-5000\n-1e5000\n-inf\n' | sort -gu"#,
        "nan\n-nan\ninf\n-1e5000\n1e-4951\n0x1p-16445\n0x1p1024\n0x1p1025\n1e400\n0x1p16383\n1e4932\ninf\n",
    );
}

#[test]
fn wc_files0_source_controls_width() {
    both(
        r#"printf 1234567890 > a.txt; printf x > b.txt
printf 'a.txt\0b.txt\0' > list0
wc -c --files0-from=list0
cat list0 | wc -c --files0-from=-"#,
        "10 a.txt\n 1 b.txt\n11 total\n10 a.txt\n1 b.txt\n11 total\n",
    );
}

#[test]
fn diff_rcs_edits_and_speed_hint() {
    both(
        r#"printf 'a\nb\nc\nd\n' > a; printf '0\na\nc\nZ\nZ\n' > b
diff -n a b; echo $?
diff --speed-large-files --rcs a b; echo $?
diff -n a a; echo $?
printf 'a\n' > a; printf 'b\nc' > b
diff -an a b; echo ":$?"
diff --speed-large-files a a; echo $?"#,
        concat!(
            "a0 1\n0\nd2 1\nd4 1\na4 2\nZ\nZ\n1\n",
            "a0 1\n0\nd2 1\nd4 1\na4 2\nZ\nZ\n1\n0\n",
            "d1 1\na1 2\nb\nc:1\n0\n"
        ),
    );
}

#[test]
fn xargs_warns_only_for_default_splitting() {
    both(
        r#"printf 'a\0' | xargs -d : echo
printf 'a\0ignored:b' | xargs --delimiter=: echo
printf 'a\0b\0' | xargs -0 echo
printf 'a\0b\0' | xargs --null echo"#,
        "a\na b\na b\na b\n",
    );
    let out = run(r"printf 'a\0' | xargs echo", false, |_| {});
    assert!(out.status.success());
    assert_eq!(out.stdout, b"a\n");
    assert!(String::from_utf8_lossy(&out.stderr).contains("NUL character"));
}
