//! Compatibility and stability regressions for jq and the file-oriented applets.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Work(PathBuf);

impl Work {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "flash-jdfx-{}-{}",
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

    fn run(&self, cmd: &str, status: i32) -> Output {
        let out = Command::new(env!("CARGO_BIN_EXE_flash-sh"))
            .current_dir(&self.0)
            .env("LC_ALL", "C.UTF-8")
            .env("FLASH_SH_JQ", "builtin")
            .env_remove("FLASH_SH_NO_INPROC")
            .env_remove("FLASH_SH_APPLET")
            .args(["-c", cmd])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(status), "{cmd}: {out:?}");
        out
    }

    fn check(&self, cmd: &str, status: i32, want: &str) {
        let out = self.run(cmd, status);
        assert!(out.stderr.is_empty(), "{cmd}: {out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), want, "{cmd}");
    }

    fn jq(&self, filter: &str, want: &str) {
        self.check(&format!("jq -nc '{filter}'"), 0, &format!("{want}\n"));
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn jq_try_propagates_control_flow() {
    let w = Work::new();
    w.jq(r#"[first(try (1,2)),isempty((1,2)?),any(try (true,false); .),all(try (false,true); .),nth(1;try (1,2,3)),limit(1;try (9,10)),(1|IN(try (1,2)))]"#,
         "[1,false,true,false,2,9,true]");
    w.jq(r#"[IN(1,error("src"); 1,error("target")),IN(empty;error("target")),first(try (1,2) catch 3)]"#,"[true,false,1]");
}

#[test]
fn jq_unicode_date_and_filter_strings() {
    let w = Work::new();
    w.jq(
        r#"[ (0|strftime("%é%Z")), "\uD83D\uDE00", "\(1 # ) "
        + 2)", ({k:"x",a:{x:42}} | .a."\(.k)"), (1.25|gmtime|.[5]) ]"#,
        r#"["%éUTC","😀","3",42,1.25]"#,
    );
    w.jq(r#"["24:00:00","00:60:00","01:02:61","01:02:03x","23:59:60"] | map(try (strptime("%T") | .[5]))"#, "[60]");
}

#[test]
fn jq_deletion_slices_and_join() {
    let w = Work::new();
    w.jq(
        "[1,2,3] | [del(.[-4]),delpaths([[-4]]),del(.[nan]),del(.[infinite])]",
        "[[1,2,3],[1,2,3],[1,2,3],[1,2,3]]",
    );
    w.jq("[1,2,3,4] | [getpath([{start:1,end:-1}]),setpath([{start:1,end:3}];[8]),delpaths([[{start:1,end:3}]])]", "[[2,3],[1,8,4],[1,4]]");
    w.jq(
        r#"[path(.[1:3]),("éabc"|path(.[-2:])),("éabc"|getpath([{start:0,end:2}]))]"#,
        r#"[[{"start":1,"end":3}],[{"start":-2,"end":null}],"éa"]"#,
    );
    w.jq(
        r#"[JOIN(["a","b"];1,0,4;.)]"#,
        r#"[[1,"b"],[0,"a"],[4,null]]"#,
    );
}

#[test]
fn jq_equality_and_numeric_literals() {
    let w = Work::new();
    w.jq(
        "[first,last,nth(1),(true|contains(false)),(false|contains(true))]",
        "[null,null,null,false,false]",
    );
    w.jq("[(nan|IN(nan)),IN(nan;nan),(nan|contains(nan)),([nan]-[nan]),([nan]|index(nan)),([nan]|indices([nan]))]", "[false,false,false,[null],null,[]]");
    w.jq(r#"[1e99999999999999999999,1e-99999999999999999999,9007199254740993%2,(-0|length),(-9007199254740993|length),"a"*0,"a"*0.5,""*1000000000]"#,r#"[1.7976931348623157e+308,0,1,0,9007199254740993,"","",""]"#);
    w.jq(
        "[{k:\"a\",v:1.50},{k:\"b\",v:9007199254740993}] | reduce .[] as $x ({}; .[$x.k] += $x.v)",
        r#"{"a":1.50,"b":9007199254740993}"#,
    );
    w.jq("9007199254740993 % 9007199254740995", "9007199254740993");
    w.jq("[{}] | reduce .[] as $x (1.50; . + $x.missing)", "1.50");
    w.put("vals", r#"{"x":null}"#);
    w.check("jq -c 'map_values(. + 1.50)' vals", 0, "{\"x\":1.50}\n");
    w.check(
        "jq -c 'map_values(9007199254740993 + .)' vals",
        0,
        "{\"x\":9007199254740993}\n",
    );
    w.put("vals", r#"{"x":-0} {"x":0}"#);
    w.check("jq -sc 'map(.x)|unique' vals", 0, "[-0]\n");
}

#[test]
fn jq_streams_duplicates_and_dynamic_group_keys() {
    let w = Work::new();
    w.put("items", "1\n2\n3\n4\n");
    w.check(
        "jq -nc --argjson x 1 --argjson x 2 '[$x,$ARGS.named.x]'",
        0,
        "[2,2]\n",
    );
    w.check("jq -nr --rawfile x items --arg x final '$x'", 0, "final\n");
    w.check("jq -c '[.,input]' items", 0, "[1,2]\n[3,4]\n");
    w.check("jq -nc --arg x old --argjson x 2 --rawfile x items --slurpfile x items '[$x,$ARGS.named.x]'", 0, "[[1,2,3,4],[1,2,3,4]]\n");
    w.put("items", r#"{"a":"foo","a":"bar","k":1,"b":"x"}"#);
    w.check(
        r#"jq -c 'select(.a=="bar") | (.a | ascii_upcase)' items"#,
        0,
        "\"BAR\"\n",
    );
    w.check(
        "jq -sc 'group_by(.k)|map(({x:42})[.[0].b])' items",
        0,
        "[42]\n",
    );
}

#[test]
fn jq_regex_flags_match_oniguruma() {
    let w = Work::new();
    w.jq(r#""a\nb"|[test("^b$"),test("^b$";"s"),test("a.b";"m"),test("a.b";"s"),test("^a.b$";"p"),test("^b";"p"),test("z*";"n")]"#, "[true,false,true,false,true,false,false]");
    w.jq(r#""baa"|[sub("a";"b";"g"),[match("a*";"gn").string],[scan("a*";"n")],split("a*";"n"),gsub("a*";"X";"n")]"#,r#"["bbb",["aa"],["aa"],["b",""],"bX"]"#);
    w.put("items", r#"{"a":"aaa"}"#);
    w.check(
        r#"jq -c '.a |= sub("a";"b";"g") | .a' items"#,
        0,
        "\"bbb\"\n",
    );
}

#[test]
fn jq_fast_paths_validate_depth_and_json_strings() {
    let w = Work::new();
    w.put("items", b"{\"a\":\"x\x7f\",\"k\x7f\":1}");
    w.check("jq -c '.a | ascii_upcase' items", 0, "\"X\\u007f\"\n");
    w.check("jq -c 'keys' items", 0, "[\"a\",\"k\\u007f\"]\n");
    w.check(
        "jq -c 'to_entries' items",
        0,
        "[{\"key\":\"a\",\"value\":\"x\\u007f\"},{\"key\":\"k\\u007f\",\"value\":1}]\n",
    );
    w.put("items", b"{\"a\":\"x\xe2\x82\"}");
    w.check("jq -r '.a' items", 0, "x�\n");
    w.check("jq -c '.a|length' items", 0, "2\n");
    w.check(r#"jq -c 'select(.a=="x�") | .a' items"#, 0, "\"x�\"\n");
    w.put(
        "items",
        format!(
            "{{\"a\":{{\"b\":{}0{}}}}}",
            "[".repeat(253),
            "]".repeat(253)
        ),
    );
    assert!(!w.run("jq -r '.a.b' items", 5).stderr.is_empty());
}

#[test]
fn diff_binary_styles_width_and_stdin() {
    let w = Work::new();
    w.put("a", b"x\0");
    w.put("b", b"x\0");
    w.check("diff -y a b", 0, "");
    w.check("diff -ys a b", 0, "Files a and b are identical\n");
    w.put("a", "abcdefghij\n");
    w.put("b", "ABCDEFGHIJ\n");
    w.check("diff -y -W24 a b", 1, "abcdefgh   |\tABCDEFGH\n");
    w.check("diff -y -W1 a b", 1, "|\n");
    w.check("diff -y -W10 a b", 1, "ab  |\tAB\n");
    w.check("diff -y -W21 a b", 1, "abcde\t  |\tABCDE\n");
    w.check("diff -y -W24 - - <a", 0, "abcdefgh\tabcdefgh\n");
    for opt in ["-p", "--show-c-function"] {
        assert!(w
            .run(&format!("diff {opt} -L A -L B a b"), 1)
            .stdout
            .starts_with(b"*** A\n--- B\n"));
    }
    assert!(w
        .run("diff -pu -L A -L B a b", 1)
        .stdout
        .starts_with(b"--- A\n+++ B\n"));
    assert!(w
        .run("diff -p --normal a b", 1)
        .stdout
        .starts_with(b"1c1\n"));
}

#[test]
fn diff_ignored_hunks_and_literal_escapes() {
    let w = Work::new();
    w.put("a", "#old\n#more\nsame\nfoo\n");
    w.put("b", "#new\nsame\nbar\n");
    w.check(
        "diff -y -W20 -I '^#' --suppress-common-lines a b",
        1,
        "foo   |\tbar\n",
    );
    w.check(
        "diff -y -W20 -I '^#' --left-column a b",
        1,
        "#old  (\n#more (\nsame  (\nfoo   |\tbar\n",
    );
    w.put("a", "1\n");
    w.put("b", "2\n");
    w.check(r"diff -q -I '\d' a b", 1, "Files a and b differ\n");
    w.put("a", "d1\n");
    w.put("b", "d2\n");
    w.check(r"diff -I '\d' a b", 0, "");
    w.put("a", "dident\nold\n");
    w.put("b", "dident\nnew\n");
    assert!(
        String::from_utf8_lossy(&w.run(r"diff -U0 -F '\d' a b", 1).stdout).contains("@@ dident")
    );
    w.put("a", "a\n");
    w.put("b", "a\n\n");
    assert!(w.run("diff -yB -W20 a b", 0).stdout.contains(&b')'));
    assert!(w.run("diff -yB -W20 b a", 0).stdout.contains(&b'('));
    w.put("a", "a\tb\n");
    w.put("b", "a       b\n");
    for opt in ["-EZ", "-ZE"] {
        w.check(&format!("diff -q {opt} a b"), 1, "Files a and b differ\n");
    }
}

#[test]
fn diff_directory_and_missing_operands() {
    let w = Work::new();
    w.put("l/f", "a\n");
    w.put("r/f", "a\n");
    assert!(w
        .run("diff -r -y l r", 0)
        .stdout
        .starts_with(b"diff -r -y l/f r/f\n"));
    assert!(String::from_utf8_lossy(&w.run("diff l -", 2).stderr).contains("cannot compare"));
    for opt in ["", "-q"] {
        let out = w.run(&format!("diff {opt} missing1 missing2"), 2);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("missing1") && err.contains("missing2"),
            "{err}"
        );
    }
    w.put("l/g", "");
    w.put("r/g/file", "");
    assert!(String::from_utf8_lossy(&w.run("diff l r", 1).stdout).contains("regular empty file"));
}

#[test]
fn find_protects_current_directory_and_separates_exec_clauses() {
    let w = Work::new();
    w.check("find . -delete", 0, "");
    assert!(w.0.is_dir());
    for root in ["./", "././"] {
        let out = w.run(&format!("find {root} -delete"), 1);
        assert!(w.0.is_dir());
        assert!(String::from_utf8_lossy(&out.stderr).contains("Invalid argument"));
    }
    w.put("one", "a");
    w.check("find one -exec echo {} + -exec echo {} +", 0, "one\none\n");
    w.run("find one -perm +a+r", 1);
    w.check("find one -perm +u+r", 0, "");
    w.put("x43", "");
    w.check(r"find x43 -regex '\x43'", 0, "x43\n");
    w.check(r"find x43 -iregex '\x43'", 0, "x43\n");
}

#[test]
fn find_time_precision_and_root_formatting() {
    let w = Work::new();
    w.put("d/f", "");
    w.check("find / d/ /tmp -maxdepth 0 -printf '<%h>'", 0, "<><d><>");
    w.check(r"find / -maxdepth 0 -execdir echo {} \;", 0, "/\n");
    fs::File::options()
        .write(true)
        .open(w.0.join("d/f"))
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::new(10, 123456000))
        .unwrap();
    w.check(
        "TZ=UTC0 find d/f -printf '%TS|%TT|%t'",
        0,
        "10.1234560000|00:00:10.1234560000|Thu Jan  1 00:00:10.1234560000 1970",
    );
}

#[cfg(unix)]
#[test]
fn diff_reports_unreadable_directories_and_files_before_size_shortcuts() {
    use std::os::unix::fs::PermissionsExt;
    let w = Work::new();
    w.put("l/file", "");
    w.put("r/file", "different size");
    for name in ["l", "l/file"] {
        let path = w.0.join(name);
        let original = fs::metadata(&path).unwrap().permissions();
        fs::set_permissions(&path, fs::Permissions::from_mode(0)).unwrap();
        // A privileged test runner may still be able to open the path.
        let denied = if path.is_dir() {
            fs::read_dir(&path).is_err()
        } else {
            fs::File::open(&path).is_err()
        };
        if denied {
            assert!(!w.run("diff -rq l r", 2).stderr.is_empty());
        }
        fs::set_permissions(&path, original).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn find_link_metadata_and_device_type() {
    let w = Work::new();
    w.put("empty", "");
    std::os::unix::fs::symlink("empty", w.0.join("link")).unwrap();
    for mode in ["-L", "-H"] {
        w.check(&format!("find {mode} link -empty -printf '%y:%l'"), 0, "f:");
    }
    w.check("find /dev/null -printf %y", 0, "c");
    w.check("find empty -cmin -1", 0, "empty\n");
}

#[test]
fn xargs_exit_codes_and_signal_abort() {
    let w = Work::new();
    w.put("a", "one\n");
    w.put("b", "two\n");
    for status in [126, 127] {
        w.check(
            &format!("echo a b | xargs -n1 sed -n 'p; q {status}'"),
            123,
            "one\ntwo\n",
        );
    }
    w.run("echo a | xargs ./no-such-program", 127);
    #[cfg(windows)]
    let child = "sh -c 'echo \"$1\"; exit 143' sh";
    #[cfg(unix)]
    let child = "/bin/sh -c 'echo \"$1\"; kill -TERM $$' sh";
    let out = w.run(&format!("echo a b | xargs -n1 {child}"), 125);
    assert_eq!(out.stdout, b"a\n");
    assert!(String::from_utf8_lossy(&out.stderr).contains("signal 15"));
}

#[test]
fn xargs_eof_quotes_and_delimiters() {
    let w = Work::new();
    for token in ["'END'", "\"END\"", r"E\ND"] {
        w.put("items", format!("a\n{token}\nb\n"));
        for opt in ["-E END", "-eEND", "-I{} -E END", "-L1 --eof=END"] {
            let cmd = if opt.starts_with("-I") {
                "echo {}"
            } else {
                "echo"
            };
            w.check(&format!("xargs {opt} {cmd} <items"), 0, "a\n");
        }
    }
    for opt in ["--eof", "-e"] {
        w.check(&format!("echo a _ b | xargs -E _ {opt} echo"), 0, "a _ b\n");
    }
    for sep in [r"\q", r"\400", r"\x41ZZ"] {
        w.run(&format!("echo a | xargs -d '{sep}' echo"), 1);
    }
    w.put("items", r"a\b");
    w.check(r"xargs -d '\' echo <items", 0, "a b\n");
    w.check("xargs -s5 echo </dev/null", 0, "\n");
}

#[test]
fn xargs_blanks_nuls_and_partial_lines() {
    let w = Work::new();
    w.put("items", "a\x0bb\x0cc\rd\u{a0}e\n");
    w.check("xargs -n1 echo <items", 0, "a\x0bb\x0cc\rd\u{a0}e\n");
    w.put("items", "\x0b\x0c a\n");
    w.check("xargs -I{} echo {} <items", 0, "a\n");
    w.put("items", "a b 'bad\n");
    assert_eq!(w.run("xargs echo <items", 1).stdout, b"a b\n");
    for cmd in ["xargs -L1 echo", "xargs -I{} echo {}"] {
        w.put("items", "a\0bad\nb\n");
        let out = w.run(&format!("{cmd} <items"), 0);
        assert_eq!(out.stdout, b"a\nb\n");
        assert!(String::from_utf8_lossy(&out.stderr).contains("NUL"));
        for line in ["'a \nb'\n", "\"a\\\nb\"\n"] {
            w.put("items", line);
            assert!(w.run(&format!("{cmd} <items"), 1).stdout.is_empty());
        }
    }
}

#[test]
fn virtual_file_descriptors_and_strict_checksums() {
    let w = Work::new();
    w.put("items", "1\n2\n");
    w.put("filter", ".+1");
    w.check("jq -c -f /dev/fd/4 /dev/fd/3 3<items 4<filter", 0, "2\n3\n");
    w.check(
        "jq -nc --rawfile x /dev/fd/3 --slurpfile y /dev/fd/4 '[$x,$y]' 3<items 4<items",
        0,
        "[\"1\\n2\\n\",[1,2]]\n",
    );
    w.check("diff /dev/fd/3 items 3<items", 0, "");
    w.check("diff -q /dev/fd/3 items 3<items", 0, "");
    w.check("xargs -a /dev/fd/3 echo 3<items", 0, "1 2\n");
    for sum in ["md5sum", "sha256sum"] {
        let line = w.run(&format!("{sum} /dev/fd/3 3<items"), 0).stdout;
        w.put("list", [b"#ok\n".as_slice(), &line].concat());
        let cmd = format!("{sum} -c --strict /dev/fd/4 3<items 4<list");
        w.check(&cmd, 0, "/dev/fd/3: OK\n");
        w.put("list", [b" #bad\n".as_slice(), &line].concat());
        assert_eq!(w.run(&cmd, 1).stdout, b"/dev/fd/3: OK\n");
    }
}
