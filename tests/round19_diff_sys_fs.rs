//! Round 19 GNU diff, system and filesystem applet regressions.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Work(PathBuf);

impl Work {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "flash-r19-a2-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn run(&self, child: bool, script: &str) -> Output {
        let exe = std::env::var_os("R19_FLASH_SH")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_flash-sh").into());
        let mut cmd = Command::new(exe);
        cmd.current_dir(&self.0)
            .args(["-c", script])
            .env("LC_ALL", "C.UTF-8")
            .env("TZ", "UTC")
            .env_remove("BASH_ENV")
            .env_remove("FLASH_SH_APPLET")
            .env_remove("FLASH_SH_ENCODED")
            .env_remove("FLASH_SH_NO_INPROC")
            .env_remove("VERSION_CONTROL")
            .env_remove("SIMPLE_BACKUP_SUFFIX");
        if child {
            cmd.env("FLASH_SH_NO_INPROC", "1");
        }
        cmd.output().unwrap()
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn both(script: &str, expected: &str) {
    for child in [false, true] {
        let out = Work::new().run(child, script);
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

#[test]
fn ifdef_unterminated_lines() {
    both(
        r#"printf old >a; printf new >b; : >empty
diff -D FL a b; echo $?
diff --ifdef=FL a empty; echo $?
diff -D FL empty b; echo $?"#,
        "#ifndef FL\nold\n#else /* FL */\nnew\n#endif /* FL */\n1\n\
         #ifndef FL\nold\n#endif /* ! FL */\n1\n#ifdef FL\nnew\n#endif /* FL */\n1\n",
    );
}

#[test]
fn conditional_groups() {
    both(
        r#"printf 'a\nb\nc\n' >a; printf 'a\n' >b
diff --old-group-format='%(n=1?ONE:MANY):%<' --unchanged-group-format='' a b; echo $?
printf 'a\nd\n' >b
diff --unchanged-group-format='%(f=F?%=:BAD)' --changed-group-format='%(n=N?bad:%(n=2?%<%>:oops))%(L=2?%(m=M?bad:ok):bad)' a b; echo $?"#,
        "MANY:b\nc\n1\na\nb\nc\nd\nok1\n",
    );
}

#[test]
fn numeric_width_and_precision() {
    both(
        r#"printf 'a\nb\n' >a; printf 'a\n' >b
diff --old-line-format='[%-5dn][%.3dn][%5.3dn][%05dn][%05.3dn]%L' --unchanged-line-format='' a b; echo $?
diff --old-group-format='[%-5dn][%.3dN][%5.3dl]' --unchanged-group-format='' a b; echo $?"#,
        "[2    ][002][  002][00002][  002]b\n1\n[1    ][000][  002]1\n",
    );
}

#[test]
fn future_zone_rules() {
    both(
        r#"TZ=America/New_York date -d '2050-07-01 12:00:00' '+%s %z %Z'
TZ=Europe/London date -d '2050-07-01 12:00:00' '+%s %z %Z'
TZ=Australia/Sydney date -d '2050-07-15 12:00:00' '+%s %z %Z'
TZ=America/New_York touch -d '2050-07-01 12:00:00' f; date -u -r f +%s"#,
        "2540304000 -0400 EDT\n2540286000 +0100 BST\n2541463200 +1000 AEST\n2540304000\n",
    );
}

#[test]
fn slash_dates_and_comments() {
    both(
        r#"for y in 00 24 68 69 99; do date -u -d "01/15/$y" +%F; done
date -u -d 'Mon, 15 Jan 2024 12:34:56 -0500 (EST)' '+%F %T %s'
touch -d '01/15/24 (nested (comment)) 12:34:56 +0000 (UTC)' f
date -u -r f '+%F %T'
date -u -d '01/15/24 (oops' 2>/dev/null; echo $?"#,
        "2000-01-15\n2024-01-15\n2068-01-15\n1969-01-15\n1999-01-15\n\
         2024-01-15 17:34:56 1705340096\n2024-01-15 12:34:56\n1\n",
    );
}

#[test]
fn second_is_a_unit() {
    both(
        r#"date -u -d 'second monday' '+%u %T'
first=$(date -u -d 'first monday' +%s); third=$(date -u -d 'third monday' +%s)
echo $((third-first))"#,
        "1 00:00:01\n1209600\n",
    );
}

#[test]
fn signed_zone_after_clock() {
    both(
        r#"for q in '-2 hours' '+2 hours' '2 hours ago' '- 2 hours'; do
date -u -d "2024-01-15 10:00:00 $q" '+%F %T'
done
date -u -d '12:00+00:60' 2>/dev/null; echo $?"#,
        "2024-01-15 13:00:00\n2024-01-15 09:00:00\n2024-01-15 08:00:00\n2024-01-15 13:00:00\n1\n",
    );
}

#[test]
fn zone_padding_and_negative_years() {
    both(
        r#"TZ=UTC-5:30 date -d @1700000000 '+|%8z|%08z|%-z|%8:z|%_8:z|%-::z|%-:::z|'
TZ=UTC+5 date -d @1 '+|%8z|%-:::z|%10::z|'
date -u -d @-62198841600 '+|%Y|%y|%C|%G|%g|'"#,
        "|+0000530|+0000530|+530|+0005:30|   +5:30|+5:30:00|+5:30|\n\
         |-0000500|-5|-005:00:00|\n|-002|02|-0|-002|02|\n",
    );
}

#[test]
fn cairo_and_jerusalem_transitions() {
    both(
        r#"for z in Africa/Cairo Asia/Jerusalem Asia/Tel_Aviv; do
TZ=$z date -d '2024-07-01 12:00' '+%z %Z'
TZ=$z date -d '2024-01-01 12:00' '+%z %Z'
done
TZ=Africa/Cairo date -d '2024-04-25 22:00 UTC' '+%F %T %Z'
TZ=Asia/Jerusalem date -d '2024-03-29 00:00 UTC' '+%F %T %Z'"#,
        "+0300 EEST\n+0200 EET\n+0300 IDT\n+0200 IST\n+0300 IDT\n+0200 IST\n\
         2024-04-26 01:00:00 EEST\n2024-03-29 03:00:00 IDT\n",
    );
}

#[test]
fn hex_timeouts() {
    #[cfg(unix)]
    both(
        r#"timeout -k 0x1p-3 0.15 sh -c 'trap "" TERM; sleep 3'; echo $?"#,
        "137\n",
    );
    both(
        r#"timeout 0x1p-3 sleep 3; echo $?
timeout -k 0X1.8p-2 0x1p2s true; echo $?
timeout --kill-after=0x1p-3 inf true; echo $?
timeout 0x1p-3bad true 2>/dev/null; echo $?"#,
        "124\n0\n0\n125\n",
    );
}

#[test]
fn env_options_and_diagnostics() {
    both(
        r#"env --ignore-signal=USR1 --default-signal=SIGUSR1 --block-signal=12 true; echo $?
env --ignore-signal --default-signal --block-signal true; echo $?
env --ignore-signal=BAD true 2>/dev/null; echo $?
env --block-signal=999 true 2>/dev/null; echo $?
env --default-signal=0 true 2>/dev/null; echo $?
env -S 'K=a\_b printenv K'"#,
        "0\n0\n125\n125\n125\na b\n",
    );
    for child in [false, true] {
        for (flag, cmd) in [("-v", "true"), ("--debug", "")] {
            let out = Work::new().run(child, &format!(
                "env {flag} -i --ignore-signal=USR1 --block-signal=USR1,USR2 --list-signal-handling X=1 {cmd}"
            ));
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(
                out.status.success()
                    && err.contains("USR1       (10): BLOCK,IGNORE")
                    && err.contains("USR2       (12): BLOCK")
                    && err.contains("setenv:   X=1"),
                "{out:?}"
            );
            if !cmd.is_empty() {
                assert_eq!(err.matches("executing: true").count(), 1);
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn env_changes_real_child_signal_state() {
    both(
        "env --ignore-signal=PIPE env --default-signal=PIPE env --list-signal-handling true",
        "",
    );
    both(
        r#"env --ignore-signal=USR1 --block-signal=USR2 python3 -c 'import signal as s; print(s.getsignal(s.SIGUSR1)==s.SIG_IGN,s.SIGUSR2 in s.pthread_sigmask(s.SIG_BLOCK,[]))'
env --ignore-signal=USR1 --block-signal=USR1 env --default-signal=USR1 python3 -c 'import signal as s; print(s.getsignal(s.SIGUSR1)==s.SIG_DFL,s.SIGUSR1 in s.pthread_sigmask(s.SIG_BLOCK,[]))'"#,
        "True True\nTrue False\n",
    );
}

#[test]
fn unsorted_disables_size_and_color() {
    both("touch a b; ls -s --color=always -f | sort", ".\n..\na\nb\n");
}

#[test]
fn quoting_styles() {
    both(
        r#"touch 'a b' plain
ls -QN 'a b'; ls -b --literal 'a b'
for q in literal locale shell shell-always shell-escape shell-escape-always c escape; do
ls --quoting-style="$q" 'a b' plain
done"#,
        "a b\na b\na b\nplain\n‘a b’\n‘plain’\n'a b'\nplain\n'a b'\n'plain'\n\
         'a b'\nplain\n'a b'\n'plain'\n\"a b\"\n\"plain\"\na\\ b\nplain\n",
    );
    #[cfg(unix)]
    both(
        r#"touch $'x\ny'; ls --quoting-style=shell-escape"#,
        "'x'$'\\n''y'\n",
    );
}

#[test]
fn indicators_and_invalid_values() {
    both(
        r#"mkdir d
for when in always yes force auto tty if-tty never no none; do ls -d --classify="$when" d; done
for style in none slash file-type classify; do ls -d --indicator-style="$style" d; done
ls -dp --classify=no d
ls --quoting-style=bad 2>/dev/null; echo $?
ls --indicator-style=bad 2>/dev/null; echo $?
ls --classify=bad 2>/dev/null; echo $?"#,
        "d/\nd/\nd/\nd\nd\nd\nd\nd\nd\nd\nd/\nd/\nd/\nd\n2\n2\n2\n",
    );
}

#[test]
fn du_time_styles() {
    both(
        r#"touch -d '2024-01-15 12:34:56' f
du -b --time f
for s in long-iso full-iso iso '+%Y/%m/%d'; do du -b --time --time-style="$s" f; done
du -b --time-style iso f
du --time-style=bad f 2>/dev/null; echo $?"#,
        "0\t2024-01-15 12:34\tf\n0\t2024-01-15 12:34\tf\n\
         0\t2024-01-15 12:34:56.000000000 +0000\tf\n0\t2024-01-15\tf\n\
         0\t2024/01/15\tf\n0\tf\n1\n",
    );
}

#[test]
fn relative_links_resolve_both_parents() {
    for child in [false, true] {
        let work = Work::new();
        fs::create_dir_all(work.0.join("real/sub")).unwrap();
        fs::create_dir(work.0.join("other")).unwrap();
        fs::write(work.0.join("real/sub/target"), b"data").unwrap();
        #[cfg(windows)]
        if let Err(e) = std::os::windows::fs::symlink_dir(r"real\sub", work.0.join("symparent")) {
            if e.raw_os_error() == Some(1314) {
                return;
            }
            panic!("{e}");
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink("real/sub", work.0.join("symparent")).unwrap();
        let out = work.run(
            child,
            "ln -sr real/sub/target symparent/link && ln -sr symparent/target other/l2",
        );
        assert!(out.status.success(), "{out:?}");
        for (path, target) in [
            ("symparent/link", "target"),
            ("other/l2", "../real/sub/target"),
        ] {
            let link = work.0.join(path);
            let expected = if cfg!(windows) {
                target.replace('/', "\\")
            } else {
                target.to_string()
            };
            assert_eq!(fs::read_link(&link).unwrap(), PathBuf::from(expected));
            assert_eq!(fs::read(link).unwrap(), b"data");
        }
    }
}

#[test]
fn cp_modes_and_device_option() {
    both(
        r#"mkdir src; echo hi >src/f
cp --reflink=auto src/f one && cp --reflink=never src/f two
cp --sparse=auto one three && cp --sparse=never two four
cp -rx src d1 && cp -r --one-file-system src d2
cat three four d1/f d2/f
cp --sparse=bad one out 2>/dev/null; echo $?
cp --reflink=bad one out 2>/dev/null; echo $?"#,
        "hi\nhi\nhi\nhi\n1\n1\n",
    );
    for child in [false, true] {
        let work = Work::new();
        let mut data = vec![0_u8; 1024 * 1024 + 33];
        data[0] = 42;
        data[500_000] = 15;
        fs::write(work.0.join("data"), &data).unwrap();
        let out = work.run(child, "cp --sparse=always data sparse");
        assert!(out.status.success(), "{out:?}");
        let sparse = work.0.join("sparse");
        assert_eq!(fs::read(&sparse).unwrap(), data);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert!(fs::metadata(sparse).unwrap().blocks() * 512 < data.len() as u64);
        }
        for opt in ["--reflink", "--reflink=always"] {
            fs::write(work.0.join("dst"), b"original").unwrap();
            let out = work.run(child, &format!("cp {opt} data dst"));
            let copied = fs::read(work.0.join("dst")).unwrap();
            if out.status.success() {
                assert_eq!(copied, data);
            } else {
                assert_eq!(out.status.code(), Some(1));
                assert!(String::from_utf8_lossy(&out.stderr).contains("clone"));
                assert_eq!(copied, b"original");
            }
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn cp_x_leaves_other_device_empty() {
    use std::os::unix::fs::MetadataExt;
    for child in [false, true] {
        let work = Work::new();
        let Ok(meta) = fs::metadata("/dev/shm") else {
            return;
        };
        if fs::metadata(&work.0).unwrap().dev() == meta.dev() {
            return;
        }
        let path = PathBuf::from("/dev/shm").join(work.0.file_name().unwrap());
        fs::create_dir(&path).unwrap();
        let other = Work(path);
        fs::write(other.0.join("omitted"), b"test").unwrap();
        fs::create_dir(work.0.join("src")).unwrap();
        std::os::unix::fs::symlink(&other.0, work.0.join("src/other")).unwrap();
        let out = work.run(child, "cp -rxL src dst");
        assert!(out.status.success(), "{out:?}");
        assert!(work.0.join("dst/other").is_dir());
        assert!(!work.0.join("dst/other/omitted").exists());
    }
}

#[test]
fn parents_normalization_stays_in_tree() {
    both(
        r#"mkdir -p tree/a/b tree/out; echo outside >outside; cd tree; echo data >a/b/f
cp --parents a/b/../b/f out && cat out/a/b/f
cp --parents ../outside out 2>/dev/null; echo $?
cp --parents a/../../outside out 2>/dev/null; echo $?"#,
        "data\n1\n1\n",
    );
}

#[cfg(unix)]
#[test]
fn symbolic_self_backup() {
    both(
        r#"echo hi >a; ln -sb a a && readlink a && cat a~
echo ok >b; ln -s --backup=numbered b b && readlink b && cat b.~1~
echo safe >c; ln -sf c c 2>/dev/null; echo $?; cat c"#,
        "a\nhi\nb\nok\n1\nsafe\n",
    );
}
