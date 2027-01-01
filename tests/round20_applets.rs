//! Round 20 find, xargs, diff, env, numeric locale and option regressions.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Work(PathBuf);

fn binary() -> PathBuf {
    // WSL can run the musl tests built by a Windows host.
    std::env::var_os("R20_FLASH_SH")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_flash-sh")))
}

impl Work {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "flash-r20-applets-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn shell(&self, child: bool, script: &str) -> Command {
        let mut cmd = Command::new(binary());
        cmd.current_dir(&self.0)
            .args(["-c", script])
            .env("LC_ALL", "C.UTF-8")
            .env("TZ", "UTC")
            .env_remove("BASH_ENV")
            .env_remove("FLASH_SH_APPLET")
            .env_remove("FLASH_SH_ENCODED")
            .env_remove("FLASH_SH_NO_INPROC")
            .env_remove("OMP_THREAD_LIMIT");
        if child {
            cmd.env("FLASH_SH_NO_INPROC", "1");
        }
        cmd
    }

    fn run(&self, script: &str, status: i32, check: impl Fn(&Output)) {
        for child in [false, true] {
            let out = self.shell(child, script).output().unwrap();
            assert_eq!(
                out.status.code(),
                Some(status),
                "child={child} {script}: {out:?}"
            );
            check(&out);
        }
    }

    fn both(&self, script: &str, expected: impl AsRef<[u8]>) {
        self.run(script, 0, |out| {
            assert!(out.stderr.is_empty(), "{script}: {out:?}");
            assert_eq!(out.stdout, expected.as_ref(), "{script}: {out:?}");
        });
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn find_execdir_rejects_insecure_search_paths_before_traversal() {
    let w = Work::new();
    for path in [
        "",
        ".",
        ".:/bin",
        ":/bin",
        "/bin:",
        "/bin::/usr/bin",
        "./sub:/bin",
        "/bin:bin",
    ] {
        for action in ["-execdir", "-okdir"] {
            w.run(
                &format!(r"env PATH='{path}' find . -maxdepth 0 {action} echo BAD \;"),
                1,
                |out| {
                    let err = String::from_utf8_lossy(&out.stderr);
                    assert!(
                        out.stdout.is_empty() && err.contains("PATH") && err.contains(action),
                        "{out:?}"
                    );
                    assert!(
                        err.contains(if path.contains("./sub") || path.ends_with(":bin") {
                            "relative path"
                        } else {
                            "current directory"
                        }),
                        "{out:?}"
                    );
                },
            );
        }
    }
    w.run(
        r"env PATH='bin:/bin' find . -false -execdir echo {} +",
        1,
        |out| {
            assert!(String::from_utf8_lossy(&out.stderr).contains("PATH"));
        },
    );
    w.both(
        r"PATH=/bin:/usr/bin find . -maxdepth 0 -execdir echo OK \;",
        "OK\n",
    );
    w.both(r"PATH=.:/bin find . -maxdepth 0 -exec echo OK \;", "OK\n");
}

#[cfg(windows)]
#[test]
fn find_execdir_windows_drive_and_semicolon_paths() {
    let w = Work::new();
    for path in [
        r"C:\bin;;D:\bin",
        r";D:\bin",
        r"C:\bin;",
        r"C:\bin;bin",
        r"C:rel",
    ] {
        w.run(
            &format!(r"env PATH='{path}' find . -maxdepth 0 -execdir echo BAD \;"),
            1,
            |out| {
                assert!(
                    out.stdout.is_empty() && String::from_utf8_lossy(&out.stderr).contains("PATH"),
                    "{out:?}"
                );
            },
        );
    }
    w.both(
        r"env PATH='C:\bin;D:/bin;C:' find . -maxdepth 0 -execdir echo OK \;",
        "OK\n",
    );
}

#[cfg(unix)]
#[test]
fn find_newer_follows_reference_only_with_h_or_l() {
    use std::os::unix::fs::symlink;
    use std::time::{Duration, UNIX_EPOCH};
    let w = Work::new();
    let old = fs::File::create(w.0.join("old")).unwrap();
    old.set_modified(UNIX_EPOCH + Duration::from_secs(1))
        .unwrap();
    fs::File::create(w.0.join("file")).unwrap();
    symlink("old", w.0.join("ref")).unwrap();
    // A future symlink mtime also makes the -cnewer comparison deterministic.
    assert!(Command::new("touch")
        .current_dir(&w.0)
        .args(["-h", "-d", "tomorrow", "ref"])
        .status()
        .unwrap()
        .success());
    for opt in [
        "-newer", "-anewer", "-cnewer", "-newermm", "-neweram", "-newercm",
    ] {
        for (mode, expected) in [("", ""), ("-P", ""), ("-L", "file\n"), ("-H", "file\n")] {
            w.both(&format!("find {mode} file {opt} ref"), expected);
        }
    }
}

#[cfg(unix)]
#[test]
fn find_xtype_reports_cycles_but_matches_dangling_links() {
    use std::os::unix::fs::symlink;
    let w = Work::new();
    symlink("missing", w.0.join("dangling")).unwrap();
    symlink("loop", w.0.join("loop")).unwrap();
    for ty in ["l", "f", "d"] {
        w.run(
            &format!("find . -mindepth 1 -maxdepth 1 -xtype {ty}"),
            1,
            |out| {
                assert_eq!(
                    out.stdout,
                    if ty == "l" { "./dangling\n" } else { "" }.as_bytes()
                );
                let err = String::from_utf8_lossy(&out.stderr);
                assert!(
                    err.contains("loop") && err.contains("Too many levels of symbolic links"),
                    "{out:?}"
                );
            },
        );
    }
}

#[test]
fn find_c_locale_matches_bytes_and_folds_only_ascii() {
    let w = Work::new();
    fs::create_dir(w.0.join("dir")).unwrap();
    fs::write(w.0.join("dir/é"), b"").unwrap();
    w.both(
        r"export LC_ALL=C
find dir/é -name '?'
find dir/é -iname 'É'
find dir/é -ipath 'DIR/É'
find dir/é -name '??'
find dir/é -path 'dir/??'
find dir/é -ipath 'DIR/??'
find dir/é -iname 'é'
LC_ALL=C.UTF-8 find dir/é -name '?'",
        "dir/é\n".repeat(5),
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("é", w.0.join("link")).unwrap();
        w.both(
            r"export LC_ALL=C
find link -lname '?'
find link -ilname 'É'
find link -lname '??'
find link -ilname '??'",
            "link\nlink\n",
        );
    }
}

#[test]
fn find_minimal_bre_and_traditional_awk_intervals() {
    let w = Work::new();
    for file in ["alpha.txt", "a{4}", "aaaa", "a+b"] {
        fs::write(w.0.join(file), b"").unwrap();
    }
    w.both(
        r"find alpha.txt -regextype posix-minimal-basic -regex '\(alpha\)\.txt'
find alpha.txt -regextype posix-minimal-basic -regex 'a[a-z]\{3,4\}\.txt'
find a+b -regextype posix-minimal-basic -regex 'a+b'
find aaaa 'a{4}' -regextype awk -regex 'a{4}'
find aaaa 'a{4}' -regextype posix-awk -regex 'a{4}'
find aaaa 'a{4}' -regextype gnu-awk -regex 'a{4}'",
        "alpha.txt\nalpha.txt\na+b\na{4}\naaaa\naaaa\n",
    );
}

#[test]
fn find_time_conversions_and_percent_flags() {
    let w = Work::new();
    let codes = "CgGhPtUVWxX";
    let fmt = |kind| {
        codes
            .chars()
            .map(|c| format!("%{kind}{c}"))
            .collect::<Vec<_>>()
            .join("|")
    };
    let stamp = "20|20|2020|Sep|pm|\t|37|37|36|09/13/20|12:26:40.0000000000";
    w.both(
        &format!(
            r"touch -d @1600000000 f; find f -printf '{}\n{}\n|%5%|%-5%|%%|%05s|\n'",
            fmt('T'),
            fmt('A')
        ),
        format!("{stamp}\n{stamp}\n|%5|%-5|%|    0|\n"),
    );
    w.run(&format!("find f -printf '{}'", fmt('C')), 0, |out| {
        assert_eq!(out.stdout.split(|&b| b == b'|').count(), codes.len());
        assert!(
            !out.stdout.contains(&b'%') && out.stderr.is_empty(),
            "{out:?}"
        );
    });
    w.run("find f -printf '%Q'", 1, |out| {
        assert!(!out.stderr.is_empty())
    });
}

#[cfg(unix)]
#[test]
fn find_ls_resolves_accounts() {
    let w = Work::new();
    fs::write(w.0.join("f"), b"").unwrap();
    w.run("find f -printf '%u %g\\n' -ls", 0, |out| {
        let text = String::from_utf8_lossy(&out.stdout);
        let (names, listing) = text.split_once('\n').unwrap();
        assert_eq!(
            listing
                .split_whitespace()
                .skip(4)
                .take(2)
                .collect::<Vec<_>>()
                .join(" "),
            names
        );
        let user = Command::new("id").arg("-un").output().unwrap();
        if user.status.success() {
            assert_eq!(
                names.split_whitespace().next().unwrap(),
                String::from_utf8_lossy(&user.stdout).trim()
            );
        }
    });
}

#[cfg(unix)]
#[test]
fn find_empty_reports_unreadable_directories() {
    use std::os::unix::fs::PermissionsExt;
    let w = Work::new();
    let dir = w.0.join("locked");
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0)).unwrap();
    if fs::read_dir(&dir).is_err() {
        w.run("find locked -maxdepth 0 -empty", 1, |out| {
            assert!(
                out.stdout.is_empty()
                    && String::from_utf8_lossy(&out.stderr).contains("Permission denied"),
                "{out:?}"
            );
        });
    }
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    w.both("find locked -maxdepth 0 -empty", "locked\n");
}

#[cfg(unix)]
#[test]
fn xargs_arg_file_preserves_non_utf8_paths() {
    use std::os::unix::ffi::OsStrExt;
    let w = Work::new();
    fs::write(
        w.0.join(std::ffi::OsStr::from_bytes(b"r\x80\xffz")),
        b"hello\n",
    )
    .unwrap();
    w.both(
        r#"file=$'r\x80\xffz'
xargs -a "$file" echo
xargs --arg-file="$file" /bin/printf '<%s>\n'"#,
        "hello\n<hello>\n",
    );
}

#[test]
fn xargs_never_substitutes_the_program_name() {
    let w = Work::new();
    for opt in ["", "-0"] {
        w.run(
            &format!(r"printf 'echo' | xargs {opt} -I '{{}}' '{{}}' hello"),
            127,
            |out| {
                assert!(
                    out.stdout.is_empty() && String::from_utf8_lossy(&out.stderr).contains("{}"),
                    "{out:?}"
                );
            },
        );
        w.both(
            &format!(r"printf 'ok' | xargs {opt} -I '{{}}' echo 'pre{{}}' '{{}}'"),
            "preok ok\n",
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn xargs_null_stdin_unless_reading_an_argument_file() {
    let w = Work::new();
    w.both(
        r"printf 'hello\n' | xargs sh -c 'readlink /proc/self/fd/0' _
printf 'hello\n' | xargs -a - /bin/sh -c 'readlink /proc/self/fd/0' _
printf 'hello\n' | xargs -a /dev/stdin /bin/sh -c 'test -p /proc/self/fd/0 && echo pipe' _
printf 'hello\n' >items
printf 'input\n' | xargs -a items /bin/sh -c 'read s; echo $s' _",
        "/dev/null\n/dev/null\npipe\ninput\n",
    );
}

#[test]
fn xargs_cr_and_single_byte_delimiters() {
    let w = Work::new();
    w.both(
        r"printf '\rc\n' | xargs -I {} printf '<%s>\n' '{}'",
        "<c>\n",
    );
    w.run("printf 'aéb' | xargs -d 'é' echo", 1, |out| {
        assert!(
            out.stdout.is_empty()
                && String::from_utf8_lossy(&out.stderr).contains("invalid argument"),
            "{out:?}"
        );
    });
    w.both(
        r"printf 'a\x80b\x80' | xargs -d $'\x80' echo
printf 'a\xffb' | xargs -d '\xff' -I {} echo '<{}>'",
        "a b\n<a>\n<b>\n",
    );
}

const PUA: &str = "p\u{10ff7f}\u{10ff80}q";

#[test]
fn diff_ifdef_regex_and_recursive_headers_keep_literal_pua() {
    let w = Work::new();
    w.both(&format!(r#"p='{PUA}'
printf 'a\n' >a; printf 'b\n' >b
diff -D "$p" a b; echo $?
printf 'x_%s_1\n' "$p" >a; printf 'x_%s_2\n' "$p" >b
diff -I "$p" a b; echo $?
printf 'fn_%s\n1\n2\n3\n4\na\n' "$p" >a; printf 'fn_%s\n1\n2\n3\n4\nb\n' "$p" >b
diff -u -F "$p" a b | grep '^@@'"#),
        format!("#ifndef {PUA}\na\n#else /* {PUA} */\nb\n#endif /* {PUA} */\n1\n0\n@@ -3,4 +3,4 @@ fn_{PUA}\n"));
    w.run(
        &format!(r#"mkdir -p a1 a2; echo a >'a1/f_{PUA}'; echo b >'a2/f_{PUA}'; diff -r -u a1 a2"#),
        1,
        |out| {
            let header = String::from_utf8_lossy(&out.stdout);
            let header = header.lines().next().unwrap();
            assert!(
                header.contains(&format!("a1/f_{PUA}")) && header.contains(&format!("a2/f_{PUA}")),
                "{header}"
            );
        },
    );
}

#[cfg(unix)]
#[test]
fn diff_ifdef_and_regex_keep_raw_bytes() {
    let w = Work::new();
    w.both(r#"p=$'r\x80\xffz'
printf 'a\n' >a; printf 'b\n' >b
diff --ifdef="$p" a b
printf 'x_%s_1\n' "$p" >a; printf 'x_%s_2\n' "$p" >b
diff -I "$p" a b; echo $?
printf 'fn_%s\n1\n2\n3\n4\na\n' "$p" >a; printf 'fn_%s\n1\n2\n3\n4\nb\n' "$p" >b
diff -u -F "$p" a b | grep -a '^@@'"#,
        b"#ifndef r\x80\xffz\na\n#else /* r\x80\xffz */\nb\n#endif /* r\x80\xffz */\n0\n@@ -3,4 +3,4 @@ fn_r\x80\xffz\n");
}

#[test]
fn cmp_information_and_nproc_prefixes() {
    let w = Work::new();
    for (cmd, prefix) in [
        ("cmp --help", "Usage: cmp"),
        ("cmp --version", "cmp "),
        ("nproc --he", "Usage: nproc"),
        ("nproc --ver", "nproc "),
    ] {
        w.run(cmd, 0, |out| {
            assert!(
                out.stdout.starts_with(prefix.as_bytes()) && out.stderr.is_empty(),
                "{out:?}"
            )
        });
    }
    w.both(
        r#"OMP_NUM_THREADS=4 nproc --ig=1
OMP_NUM_THREADS=4 nproc --ig 2
test "$(nproc --all)" = "$(nproc --al)" && echo OK"#,
        "3\n2\nOK\n",
    );
}

#[test]
fn env_and_printenv_preserve_literal_tunnel_characters() {
    let w = Work::new();
    let key = format!("PK_{PUA}");
    let pair = format!("{key}={PUA}");
    for child in [false, true] {
        for cmd in ["env -0", "printenv -0"] {
            let out = w.shell(child, cmd).env(&key, PUA).output().unwrap();
            assert!(
                out.status.success()
                    && out
                        .stdout
                        .split(|&b| b == 0)
                        .any(|entry| entry == pair.as_bytes()),
                "{cmd} child={child}"
            );
        }
        let out = w
            .shell(child, &format!("printenv '{key}'"))
            .env(&key, PUA)
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, format!("{PUA}\n").as_bytes());
    }
}

#[cfg(unix)]
#[test]
fn env_and_printenv_native_and_shell_raw_keys() {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::process::CommandExt;
    let w = Work::new();
    let key = std::ffi::OsStr::from_bytes(b"RK_r\x80\xffz");
    let value = std::ffi::OsStr::from_bytes(b"v\x81");
    for applet in ["env", "printenv"] {
        let mut native = Command::new(binary());
        native
            .arg0(applet)
            .arg("-0")
            .env_remove("FLASH_SH_APPLET")
            .env_remove("FLASH_SH_ENCODED");
        let cmd = format!("{applet} -0");
        for mut command in [native, w.shell(false, &cmd), w.shell(true, &cmd)] {
            let out = command.env(key, value).env(PUA, PUA).output().unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            let mut entries = out.stdout.split(|&b| b == 0);
            assert!(
                entries.clone().any(|entry| entry == b"RK_r\x80\xffz=v\x81"),
                "{applet} raw key"
            );
            assert!(
                entries.any(|entry| entry == format!("{PUA}={PUA}").as_bytes()),
                "{applet} literal key"
            );
        }
    }
}

#[test]
fn sort_general_numeric_obeys_decimal_point_including_exponents() {
    Work::new().both(
        r"printf '1,5\n1,2\n1,5e2\n100\n-1,5\n-1,2\n1.9\n' | LC_ALL=de_DE.utf8 sort -g
printf '1,5\n1,2\n1,5e2\n100\n' | LC_ALL= LC_NUMERIC=fr_FR.utf8 sort --general-numeric-sort",
        "-1,5\n-1,2\n1.9\n1,2\n1,5\n100\n1,5e2\n1,2\n1,5\n100\n1,5e2\n",
    );
}

#[test]
fn numeric_locale_territories_affect_printf_seq_and_sort() {
    let locales = [
        "de_CH", "de_LI", "it_CH", "it_LI", "es_MX", "es_US", "es_PE", "es_DO", "es_PR", "es_GT",
        "es_PA", "es_HN", "es_NI", "es_SV", "es_CR",
    ];
    let script = format!(
        r"for loc in {}; do
export LC_ALL=$loc.utf8
printf '%.2f\n' 1.25
seq 0 0.5 1
for flag in -n -g -h; do printf '1.5\n1.2\n1.15\n' | sort $flag; done
done",
        locales.join(" ")
    );
    let one = format!("1.25\n0.0\n0.5\n1.0\n{}", "1.15\n1.2\n1.5\n".repeat(3));
    Work::new().both(&script, one.repeat(locales.len()));
}
