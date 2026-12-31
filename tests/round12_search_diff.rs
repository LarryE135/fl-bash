//! Round 12 regressions for search, file comparisons, batching and JSON output.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Work(PathBuf);

impl Work {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "flash-r12-search-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn put(&self, file: &str, data: impl AsRef<[u8]>) {
        let path = self.0.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn run(&self, cmd: &str, code: i32) -> Output {
        let out = Command::new(env!("CARGO_BIN_EXE_flash-sh"))
            .current_dir(&self.0)
            .env("LC_ALL", "C.UTF-8")
            .env("TZ", "UTC")
            .env("FLASH_SH_JQ", "builtin")
            .env_remove("GREP_COLORS")
            .env_remove("GREP_COLOR")
            .env_remove("FLASH_SH_NO_INPROC")
            .env_remove("FLASH_SH_APPLET")
            .args(["-c", cmd])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{cmd}: {out:?}");
        out
    }

    fn check(&self, cmd: &str, code: i32, expected: impl AsRef<[u8]>) {
        let out = self.run(cmd, code);
        assert!(out.stderr.is_empty(), "{cmd}: {out:?}");
        assert_eq!(out.stdout, expected.as_ref(), "{cmd}: {out:?}");
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn find_large_boolean_chains_short_circuit_and_drop_safely() {
    let w = Work::new();
    w.put("x", "");
    // Build argv inside the shell to avoid the Windows command-line size limit.
    for (name, op, last) in [("x", "-a", "-true"), ("none", "-o", "-true")] {
        w.check(&format!(r#"p=(); for ((i=0;i<20000;i++)); do p+=(-name {name} {op}); done; find x "${{p[@]}}" {last}"#), 0, "x\n");
    }
    w.check("find x -false -a -print -o -true -o -print", 0, "");
    w.check("find x -print , -false , -print", 0, "x\nx\n");
}

#[test]
fn find_file_actions_and_guarded_delete() {
    let w = Work::new();
    w.put("data", "123");
    w.put("keep", "");
    w.put("empty", "old");
    w.check(
        "find data -fprint lines -fprint0 paths0 -fprintf fmt '%f:%s' -fls list",
        0,
        "",
    );
    assert_eq!(fs::read(w.0.join("lines")).unwrap(), b"data\n");
    assert_eq!(fs::read(w.0.join("paths0")).unwrap(), b"data\0");
    assert_eq!(fs::read(w.0.join("fmt")).unwrap(), b"data:3");
    assert!(fs::read(w.0.join("list")).unwrap().ends_with(b" data\n"));
    w.check("find data -false -fprint empty", 0, "");
    assert_eq!(fs::metadata(w.0.join("empty")).unwrap().len(), 0);
    w.run("find data -fprint nowhere/out -delete", 1);
    assert!(w.0.join("data").exists());
    w.check(
        "find data keep -inum $(find data -printf %i) -fprint deleted -delete",
        0,
        "",
    );
    assert!(!w.0.join("data").exists());
    assert_eq!(fs::read(w.0.join("deleted")).unwrap(), b"data\n");
    assert!(w
        .run("find keep -ls -delete", 0)
        .stdout
        .ends_with(b" keep\n"));
    assert!(!w.0.join("keep").exists());
}

#[test]
fn find_regex_dialects_and_backreferences() {
    let w = Work::new();
    w.put("abcabc", "");
    w.put("abcxyz", "");
    w.put("a+b", "");
    w.check(r"find abcabc abcxyz -regex '\(abc\)\1'", 0, "abcabc\n");
    w.check(
        r"find abcabc -regextype posix-basic -iregex '\(ABC\)\1'",
        0,
        "abcabc\n",
    );
    w.check(
        r"find abcabc -regextype posix-extended -regex '(abc)\1'",
        0,
        "abcabc\n",
    );
    w.check(
        "find a+b -regextype posix-minimal-basic -regex 'a+b'",
        0,
        "a+b\n",
    );
    w.check(r"find abcabc -regex '\(a\)\1'", 0, "");
}

#[test]
fn find_link_target_globs() {
    let w = Work::new();
    fs::create_dir(w.0.join("Target")).unwrap();
    w.check("find Target -lname '*'", 0, "");
    #[cfg(unix)]
    std::os::unix::fs::symlink("Target", w.0.join("link")).unwrap();
    #[cfg(windows)]
    {
        // Directory junctions expose a link target without requiring the
        // Windows privilege to create symbolic links.
        let result = Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J", "link", "Target"])
            .current_dir(&w.0)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
    }
    w.check("find link -lname '*Ta*'", 0, "link\n");
    w.check("find link -ilname '*ta*'", 0, "link\n");
    w.check("find -L link -lname '*'", 0, "");
}

#[test]
fn find_daystart_and_stat_fields() {
    let w = Work::new();
    w.put("f", "123");
    w.check("find f -daystart -mtime 0", 0, "f\n");
    let f = fs::File::options().write(true).open(w.0.join("f")).unwrap();
    let ts = std::time::UNIX_EPOCH + std::time::Duration::new(3661, 123456000);
    f.set_times(fs::FileTimes::new().set_accessed(ts).set_modified(ts))
        .unwrap();
    drop(f);
    w.check(
        "find f -daystart -mtime +1 -printf '%Tk|%T+|%TI|%Tp|%Te|%Ts|%As'",
        0,
        " 1|1970-01-01+01:01:01.1234560000|01|AM| 1|3661|3661",
    );
    let out = w.run("find f -printf '%b|%u|%g|%U|%G|%Cs'", 0);
    let text = String::from_utf8(out.stdout).unwrap();
    let fields: Vec<_> = text.split('|').collect();
    assert_eq!(fields.len(), 6);
    assert!(!fields[1].is_empty() && !fields[2].is_empty());
    for i in [0, 3, 4, 5] {
        fields[i].parse::<u64>().unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = fs::metadata(w.0.join("f")).unwrap();
        assert_eq!(fields[0], m.blocks().to_string());
        assert_eq!(fields[3], m.uid().to_string());
        assert_eq!(fields[4], m.gid().to_string());
    }
}

#[test]
fn grep_posix_escapes_and_repeated_alternatives() {
    let w = Work::new();
    w.put("f", "dDx41Az\n1XA\nabcabc\nabc\n");
    for mode in ["G", "E"] {
        w.check(&format!(r"grep -{mode} '\d\D\x41\A\z' f"), 0, "dDx41Az\n");
        w.check(&format!(r"grep -{mode} '\<abc\>' f"), 0, "abc\n");
    }
    w.check(r"grep -Eo '(ab|abc)+' f", 0, "abcabc\nabc\n");
    w.check(r"grep -Go '\(ab\|abc\)\+' f", 0, "abcabc\nabc\n");
    w.check(r"grep -Eo '(ab|abc){2}' f", 0, "abcabc\n");
    w.check(r"grep -Po '(ab|abc)+' f", 0, "ab\nab\nab\n");
}

#[test]
fn grep_explicit_operands_and_exclusion_file() {
    let w = Work::new();
    w.put("d/f.txt", "match\n");
    w.put("d/f.log", "match\n");
    w.put("exclude", "*.log\n*.bak\n");
    for opt in ["", "-r"] {
        for filter in [
            "--include='*.txt'",
            "--exclude='*.log'",
            "--exclude-from=exclude",
        ] {
            w.check(
                &format!("grep {opt} {filter} match d/f.log d/f.txt"),
                0,
                "d/f.txt:match\n",
            );
        }
    }
    w.check("grep -R --exclude-dir=d match d/", 1, "");
    w.check(
        "grep -r --exclude-from exclude match d",
        0,
        "d/f.txt:match\n",
    );
    w.run("grep --exclude-from=missing match d/f.txt", 2);
}

#[test]
fn grep_utf8_binary_probe_and_chunk_boundary() {
    let w = Work::new();
    w.put("bad", b"hit\xff\xfe\n");
    let out = w.run("grep hit bad", 0);
    assert_eq!(out.stderr, b"grep: bad: binary file matches\n");
    assert!(out.stdout.is_empty());
    w.check("grep -I hit bad", 1, "");
    w.check("grep -a hit bad", 0, b"hit\xff\xfe\n");
    w.check("LC_ALL=C grep hit bad", 0, b"hit\xff\xfe\n");
    let mut data = vec![b'x'; 256 * 1024 - 1];
    data.extend_from_slice("中\nhit\n".as_bytes());
    w.put("wide", &data);
    w.check("grep -I hit wide", 0, "hit\n");
    data.push(0xe2);
    w.put("wide", data);
    w.check("grep -Iq hit wide", 1, "");
}

#[test]
fn grep_context_only_and_prefix_widths() {
    let w = Work::new();
    w.put("f", "x\nz\nx\na\nb\nc\nx\n");
    w.check("grep -oC1 x f", 0, "x\nx\n--\nx\n");
    w.check("grep -oA1 --group-separator=gap x f", 0, "x\nx\ngap\nx\n");
    w.check("grep -oB1 --no-group-separator x f", 0, "x\nx\nx\n");
    w.check("grep -Tnb x f", 0, " 1: 0:\tx\n 3: 4:\tx\n 7:12:\tx\n");
}

#[test]
fn grep_pcre_vm_and_errors() {
    let w = Work::new();
    w.put("in", "foobar\nfoofoo\n");
    w.check("grep -q foo in >&-", 0, "");
    for re in [
        "(?x) f o o (?= b a r )",
        "f(?#txt)oo(?=bar)",
        "(?<k>foo)(?=bar)",
        "(?P<k>foo)(?=bar)",
        "(?i:FOO)(?=bar)",
        "f(?i)OO(?=BAR)",
    ] {
        w.check(&format!("grep -Po '{re}' in"), 0, "foo\n");
    }
    for re in [r"(?<w>foo)\k<w>", r"(?P<w>foo)(?P=w)"] {
        w.check(&format!("grep -Po '{re}' in"), 0, "foofoo\n");
    }
    for cmd in [
        "grep -P -e foo -e bar in",
        "grep -P -f in in",
        "grep foo in >&-",
    ] {
        assert!(!w.run(cmd, 2).stderr.is_empty());
    }
}

#[test]
fn grep_colored_prefixes_matches_and_groups() {
    let w = Work::new();
    w.put("f", "x\nz\nx\n");
    w.check("GREP_COLORS='fn=31:ln=32:bn=33:se=34:mt=35:ne' grep --color=always -HnbC0 x f", 0,
        concat!("\x1b[31mf\x1b[m\x1b[34m:\x1b[m\x1b[32m1\x1b[m\x1b[34m:\x1b[m\x1b[33m0\x1b[m\x1b[34m:\x1b[m\x1b[35mx\x1b[m\n",
            "\x1b[34m--\x1b[m\n",
            "\x1b[31mf\x1b[m\x1b[34m:\x1b[m\x1b[32m3\x1b[m\x1b[34m:\x1b[m\x1b[33m4\x1b[m\x1b[34m:\x1b[m\x1b[35mx\x1b[m\n"));
    w.check(
        "GREP_COLOR=33 grep --color=always -m1 x f",
        0,
        "\x1b[33m\x1b[Kx\x1b[m\x1b[K\n",
    );
}

#[test]
fn diff_quoted_headers_timezones_and_recursive_options() {
    let w = Work::new();
    w.put("l/a b", "left\n");
    w.put("r/a b", "right\n");
    for name in ["l/a b", "r/a b"] {
        fs::File::options()
            .write(true)
            .open(w.0.join(name))
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();
    }
    let out = w.run("TZ=Asia/Tokyo diff -ru -x '*.log' l r", 1);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.starts_with("diff -ru -x '*.log' \"l/a b\" \"r/a b\"\n--- \"l/a b\"\t1970-01-01 09:00:00.000000000 +0900\n+++ \"r/a b\"\t"), "{text}");
    let ctx = w.run("TZ=Asia/Tokyo diff -c 'l/a b' 'r/a b'", 1);
    assert!(ctx
        .stdout
        .starts_with(b"*** \"l/a b\"\tThu Jan  1 09:00:00 1970\n"));
}

#[test]
fn diff_bre_backreferences() {
    let w = Work::new();
    w.put("a", "abab\nzz\n");
    w.put("b", "abab\nyy\n");
    w.check(r"diff -I '^\(.\)\1$' a b", 0, "");
    let out = w.run(r"diff -U0 -F '^\(..\)\1$' a b", 1);
    assert!(String::from_utf8_lossy(&out.stdout).contains("@@ -2 +2 @@ abab\n"));
}

#[test]
fn diff_tabs_color_and_minimal() {
    let w = Work::new();
    w.put("a", "x\ta\n");
    w.put("b", "x\tb\n");
    w.check(
        "diff -dt --tabsize=4 --horizon-lines=1 a b",
        1,
        "1c1\n< x   a\n---\n> x   b\n",
    );
    w.check(
        "diff -T --minimal --color=never a b",
        1,
        "1c1\n<\tx\ta\n---\n>\tx\tb\n",
    );
    w.check(
        "diff --color=always a b",
        1,
        "\x1b[36m1c1\x1b[0m\n\x1b[31m< x\ta\x1b[0m\n---\n\x1b[32m> x\tb\x1b[0m\n",
    );
    w.put("b", "x   a\n");
    w.check("diff --color=auto -E --tabsize 4 a b", 0, "");
    w.run("diff --tabsize=0 a b", 2);
    w.run("diff --horizon-lines=bad a b", 2);
}

#[test]
fn diff_conditional_and_custom_formats() {
    let w = Work::new();
    w.put("a", "common\nold\n");
    w.put("b", "common\nnew\n");
    w.check(
        "diff -D FLAG a b",
        1,
        "common\n#ifndef FLAG\nold\n#else /* FLAG */\nnew\n#endif /* FLAG */\n",
    );
    w.check("diff --ifdef=FLAG a a", 0, "common\nold\n");
    w.check(
        "diff --old-line-format='-%dn:%L' --new-line-format='+%L' --unchanged-line-format='' a b",
        1,
        "-2:old\n+new\n",
    );
    w.check(
        r"diff --changed-group-format='[%<%>]' --unchanged-line-format='=%L' a b",
        1,
        "=common\n[old\nnew\n]",
    );
    w.check("diff --unchanged-line-format='%l%%' a a", 0, "common%old%");
}

#[test]
fn diff_multiple_operands_both_directions() {
    let w = Work::new();
    for name in ["a", "b", "c"] {
        w.put(name, format!("{name}\n"));
    }
    w.check(
        "diff -q --from-file=a a b c",
        1,
        "Files a and b differ\nFiles a and c differ\n",
    );
    w.check(
        "diff -q --to-file c b a",
        1,
        "Files b and c differ\nFiles a and c differ\n",
    );
    w.run("diff --from-file=a --to-file=b c", 2);
}

#[test]
fn xargs_preserves_required_batches() {
    let w = Work::new();
    for opts in ["-L1", "-l", "--max-lines", "-n2 -x", "--max-args=2 --exit"] {
        let out = w.run(&format!("echo 'abc def' | xargs {opts} -s10 echo"), 1);
        assert!(out.stdout.is_empty() && String::from_utf8_lossy(&out.stderr).contains("too long"));
    }
    w.check(r"printf 'a\nb\nc\n' | xargs -l2 echo", 0, "a b\nc\n");
    w.check(
        r"printf 'a\nb\nc\n' | xargs --max-lines=2 echo",
        0,
        "a b\nc\n",
    );
    w.check("echo 'abc def' | xargs -s10 echo", 0, "abc\ndef\n");
    let out = w.run("echo yes | xargs --show-limits -s32 echo", 0);
    assert_eq!(out.stdout, b"yes\n");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("command buffer we are actually using: 32")
    );
}

#[test]
fn jq_deep_runtime_values_stop_at_the_print_limit() {
    let w = Work::new();
    w.check(
        "jq -nc 'reduce range(0;20000) as $i (null; [.])'",
        0,
        format!("{}<skipped: too deep>{}\n", "[".repeat(257), "]".repeat(257)),
    );
    w.check(
        "jq -ncS 'reduce range(0;300) as $i (0; {z:1,a:.})'",
        0,
        format!(
            "{}<skipped: too deep>,\"z\":<skipped: too deep>}}{}\n",
            "{\"a\":".repeat(257),
            ",\"z\":1}".repeat(256)
        ),
    );
}

#[test]
fn jq_values_wrapped_past_the_input_depth_limit() {
    let w = Work::new();
    w.put("scalar", format!("{}1{}", "[".repeat(255), "]".repeat(255)));
    w.check(
        "jq -c '[.]' scalar",
        0,
        format!("{}1{}\n", "[".repeat(256), "]".repeat(256)),
    );
    let skipped = format!("{}<skipped: too deep>{}", "[".repeat(257), "]".repeat(257));
    w.check("jq -c '[.]|[.]' scalar", 0, format!("{skipped}\n"));
    w.put("empty", format!("{}{}", "[".repeat(256), "]".repeat(256)));
    let out = w.run("jq '[.]|[.]' empty", 0);
    let pretty = String::from_utf8(out.stdout).unwrap();
    assert_eq!(pretty.lines().map(str::trim).collect::<String>(), skipped);
}
