//! Issue #31, round 7 regressions. Only operate on fresh, private fixtures.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Work(PathBuf);

impl Work {
    fn new() -> Self {
        static SERIAL: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "flsh-round7-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn put(&self, name: &str, data: &str) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn link(&self, src: &str, dst: &str) {
        fs::hard_link(self.0.join(src), self.0.join(dst)).unwrap();
    }

    fn check(&self, name: &str, contents: &str) {
        assert_eq!(
            fs::read(self.0.join(name)).unwrap(),
            contents.as_bytes(),
            "{name}"
        );
    }

    fn run(&self, script: &str, status: i32) -> Output {
        let result = Command::new(env!("CARGO_BIN_EXE_flash-sh"))
            .args(["-c", script])
            .current_dir(&self.0)
            .env_remove("VERSION_CONTROL")
            .env_remove("SIMPLE_BACKUP_SUFFIX")
            .env("LC_ALL", "C.UTF-8")
            .env("FLASH_SH_JQ", "builtin")
            .env_remove("FLASH_SH_APPLET")
            .env_remove("FLASH_SH_NO_INPROC")
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(status), "{script}: {result:?}");
        result
    }

    fn output(&self, script: &str, bytes: &[u8]) {
        let result = self.run(script, 0);
        assert!(result.stderr.is_empty(), "{script}: {result:?}");
        assert_eq!(result.stdout, bytes, "{script}");
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn simple_backups_never_consume_an_earlier_output() {
    for cmd in ["cp", "mv", "ln -f"] {
        let w = Work::new();
        w.put("a/item~", "first");
        w.put("b/item", "second");
        w.put("last", "third");
        w.put("out/item", "original");
        let r = w.run(&format!("{cmd} -b a/item~ b/item last out"), 1);
        assert!(!r.stderr.is_empty());
        w.check("out/item~", "first");
        w.check("out/item", "original");
        w.check("b/item", "second");
        w.check("out/last", "third");
        assert_eq!(w.0.join("a/item~").exists(), cmd != "mv");
        assert_eq!(fs::read_dir(w.0.join("out")).unwrap().count(), 3);
        // An existing numbered backup selects the next free number.
        w.put("out/item.~1~", "archive");
        w.output(&format!("{cmd} -b b/item out"), b"");
        w.check("out/item.~1~", "archive");
        w.check("out/item.~2~", "original");
        w.check("out/item", "second");
        w.check("out/item~", "first");
    }
}

#[test]
fn sed_in_place_protects_other_operands_in_both_orders() {
    let w = Work::new();
    w.put("config", "before");
    w.put("config.bak", "prior");
    let r = w.run("sed -i.bak s/before/after/ config ./config.bak", 4);
    assert!(!r.stderr.is_empty());
    w.check("config", "before");
    w.check("config.bak", "prior");
    assert_eq!(fs::read_dir(&w.0).unwrap().count(), 2);
    w.run("sed -i.bak s/prior/edited/ config.bak config", 4);
    w.check("config", "before");
    w.check("config.bak", "edited");
    w.check("config.bak.bak", "prior");
    assert_eq!(fs::read_dir(&w.0).unwrap().count(), 3);
}

#[test]
fn retrying_link_copy_keeps_the_original_backup_independent() {
    for (args, backup) in [("-lb", "dst~"), ("-l --backup=numbered", "dst.~1~")] {
        let w = Work::new();
        w.put("src", "new");
        w.put("dst", "original");
        w.output(&format!("cp {args} src dst && cp {args} src dst"), b"");
        w.check(backup, "original");
        assert!(!w.0.join("dst.~2~").exists());
        w.put(backup, "edit");
        w.check("src", "new");
        w.check("dst", "new");
        w.put("dst", "linked");
        w.check("src", "linked");
        w.check(backup, "edit");
    }
}

#[test]
fn declining_directory_descent_does_not_consume_the_next_operand() {
    let w = Work::new();
    w.put("tree/sub/item", "file");
    w.put("keep", "keep");
    w.put("purge", "remove");
    w.put("answers", "y\nn\nn\ny\n");
    let result = w.run("rm -ri tree keep purge <answers", 0);
    assert_eq!(result.stderr.iter().filter(|&&b| b == b'?').count(), 4);
    w.check("tree/sub/item", "file");
    w.check("keep", "keep");
    assert!(!w.0.join("purge").exists());
}

#[test]
fn a_skipped_directory_suppresses_ancestors_but_not_siblings() {
    let w = Work::new();
    w.put("tree/a/nested/item", "file");
    w.put("tree/a/z", "sibling");
    w.put("tree/z", "keep");
    w.put("last", "remove");
    w.put("answers", "y\ny\nn\ny\nn\ny\n");
    w.run("rm -ri tree last <answers", 0);
    w.check("tree/a/nested/item", "file");
    w.check("tree/z", "keep");
    assert!(!w.0.join("tree/a/z").exists());
    assert!(!w.0.join("last").exists());
}

#[test]
fn a_failed_directory_removal_still_prompts_for_siblings() {
    let w = Work::new();
    w.put("tree/a/file", "keep");
    w.put("tree/z", "keep");
    w.put("purge", "remove");
    w.put("keep", "keep");
    // Decline a/file, then agree to remove the nonempty directory a.
    w.put("answers", "y\ny\nn\ny\nn\ny\nn\n");
    w.run("rm -ri tree purge keep <answers", 1);
    w.check("tree/a/file", "keep");
    w.check("tree/z", "keep");
    assert!(!w.0.join("purge").exists());
    w.check("keep", "keep");
}

#[test]
fn interactive_collisions_take_one_answer_and_still_protect_earlier_outputs() {
    for command in ["cp", "ln"] {
        let w = Work::new();
        w.put("left/a", "left");
        w.put("right/a", "right");
        w.put("b", "new");
        w.put("out/b", "old");
        w.put("answers", "y\nn\n");
        let result = w.run(&format!("{command} -i left/a right/a b out/ <answers"), 1);
        assert_eq!(result.stderr.iter().filter(|&&b| b == b'?').count(), 2);
        w.check("out/a", "left");
        w.check("out/b", "old");
    }
}

#[test]
fn duplicate_or_missing_copy_sources_do_not_take_the_next_answer() {
    let w = Work::new();
    w.put("left/a", "left");
    w.put("b", "new");
    w.put("out/b", "old");
    w.put("answers", "y\nn\n");
    let result = w.run("cp -i left/a left/a missing/a b out/ <answers", 1);
    assert_eq!(result.stderr.iter().filter(|&&b| b == b'?').count(), 1);
    w.check("out/a", "left");
    w.check("out/b", "new");
}

#[test]
fn interactive_link_to_itself_still_prompts() {
    let w = Work::new();
    w.put("out/a", "same");
    w.put("out/b", "old");
    w.put("b", "new");
    w.put("answers", "y\nn\n");
    let result = w.run("ln -i out/a b out/ <answers", 1);
    assert_eq!(result.stderr.iter().filter(|&&b| b == b'?').count(), 2);
    w.check("out/a", "same");
    w.check("out/b", "old");
}

#[test]
fn require_existing_checks_components_before_dot_dot() {
    let w = Work::new();
    w.put("target/side/name", "OK");
    w.put("target/file", "plain");
    for cmd in ["realpath", "readlink"] {
        for bad in ["missing", "file"] {
            let result = w.run(&format!("{cmd} -e target/{bad}/../side/name"), 1);
            assert!(result.stdout.is_empty());
            assert_eq!(result.stderr.is_empty(), cmd == "readlink");
        }
        let valid = w.run(&format!("{cmd} -e target/side/../side/name"), 0);
        assert!(valid.stdout.ends_with(b"/target/side/name\n"));
    }
    w.output(
        "realpath -m --relative-to=. target/missing/../side/name",
        b"target/side/name\n",
    );
}

#[test]
fn du_counts_file_identity_across_operand_spellings_and_input_modes() {
    let w = Work::new();
    w.put("a", "abc");
    w.put("b", "12");
    w.link("a", "c");
    w.output("du -cb a ./a b c", b"3\ta\n2\tb\n5\ttotal\n");
    w.output("du -b0 c b a", b"3\tc\x002\tb\0");
    w.output("du -cbl a b c", b"3\ta\n2\tb\n3\tc\n8\ttotal\n");
    w.output(
        "du --apparent-size -B1 --total c b a",
        b"3\tc\n2\tb\n5\ttotal\n",
    );
    w.output("du -k --apparent-size a b c", b"1\ta\n1\tb\n");
    w.output(
        r"printf 'a\0b\0c\0' | du -cb --files0-from=-",
        b"3\ta\n2\tb\n5\ttotal\n",
    );
    w.output(r"printf 'c\0a\0' | xargs -0 du -cb", b"3\tc\n3\ttotal\n");
}

#[test]
fn du_deduplicates_directory_entries_even_below_max_depth() {
    let w = Work::new();
    w.put("box/a", "abc");
    w.put("box/sub/b", "12");
    w.link("box/a", "box/sub/alias");
    w.link("box/a", "outside");
    w.output("du -bsc box outside", b"5\tbox\n5\ttotal\n");
    w.output("du -bsc outside box", b"3\toutside\n2\tbox\n5\ttotal\n");
    w.output("du -bsl box", b"8\tbox\n");
    w.output("du --inodes -s box", b"4\tbox\n");
    w.output(
        "du -ba box",
        b"3\tbox/a\n2\tbox/sub/b\n2\tbox/sub\n5\tbox\n",
    );
    w.output("du -bs --exclude=a box", b"5\tbox\n");
}

#[test]
fn du_keeps_file_ids_across_directory_read_batches() {
    let w = Work::new();
    w.put("box/source", "abc");
    // Span several directory pages on Windows, then reuse the ID as a separate operand.
    for i in 0..240 {
        w.link("box/source", &format!("box/{i:03}-{:096}", 0));
    }
    w.put("box/z", "x");
    w.link("box/source", "alias");
    w.output("du -bsc box alias", b"4\tbox\n4\ttotal\n");
    w.output("du -bsc alias box", b"3\talias\n1\tbox\n4\ttotal\n");
    w.output("du -bs box", b"4\tbox\n");
    w.output("du -bsl box", b"724\tbox\n");
}

#[test]
fn ls_handles_backups_nul_records_extensions_and_locale_quoting() {
    let w = Work::new();
    for name in ["box/.cache", "box/a b", "box/note~", "box/è"] {
        w.put(name, "");
    }
    w.output("LC_ALL=C ls -1AB box", ".cache\na b\nè\n".as_bytes());
    w.output(
        "ls -A --ignore-backups --zero box",
        ".cache\0a b\0è\0".as_bytes(),
    );
    w.output("ls -AX box", "a b\nnote~\nè\n.cache\n".as_bytes());
    w.output("LC_ALL=C ls -b box", b"a\\ b\nnote~\n\\303\\250\n");
    w.output(
        "LC_ALL=C ls -Q box",
        b"\"a b\"\n\"note~\"\n\"\\303\\250\"\n",
    );
    w.output(
        "LC_ALL=C.UTF-8 ls -Q box",
        "\"a b\"\n\"note~\"\n\"è\"\n".as_bytes(),
    );
    w.output("ls -QBp --zero box", "a b\0è\0".as_bytes());
    w.output("ls -B box/note~", b"box/note~\n");
}

#[test]
fn find_printf_uses_the_operand_and_byte_width_even_for_partial_utf8() {
    let w = Work::new();
    w.put("tree/中文稿.txt", "abc");
    w.put("more/🙂x", "x");
    w.output(
        r"find tree/ more -type f -printf '%H|%P|%f\0'",
        "tree/|中文稿.txt|中文稿.txt\0more|🙂x|🙂x\0".as_bytes(),
    );
    for locale in ["C", "C.UTF-8"] {
        w.output(
            &format!(r"LC_ALL={locale} find tree -type f -printf '%5.3f|%-4.2P|%.0f|%04s\0'"),
            b"  \xe4\xb8\xad|\xe4\xb8  ||0003\0",
        );
        w.output(
            &format!(r"LC_ALL={locale} find more -type f -printf '%.3f\0' >result"),
            b"",
        );
        assert_eq!(fs::read(w.0.join("result")).unwrap(), b"\xf0\x9f\x99\0");
    }
}

#[test]
fn find_links_tests_real_counts_and_rejects_nonintegers() {
    let w = Work::new();
    w.put("box/a", "a");
    w.put("box/b", "b");
    w.link("box/a", "box/c");
    w.output("find box -type d -links +0", b"box\n");
    w.output("find box -type f -links 2", b"box/a\nbox/c\n");
    w.output("find box -type f -links +1", b"box/a\nbox/c\n");
    w.output("find box -type f -links -2", b"box/b\n");
    for bad in ["1.5", "+", "abc", ""] {
        let result = w.run(&format!("find box -links '{bad}'"), 1);
        assert!(result.stdout.is_empty() && !result.stderr.is_empty());
    }
}

#[test]
fn associative_defaults_use_string_keys_including_through_namerefs() {
    let w = Work::new();
    w.output(
        r#"
declare -A m=([0]=keep [03]='')
color=3
fill() {
  local -n tab=$1
  local k='new color'
  : "${tab[color]:=blue}" "${tab[color]=red}" "${tab["$k"]:=${tab[03]=empty}}"
  : "${tab[03]:=padded}"
}
fill m
printf '%s\n' "${m[0]}" "${m[color]}" "${m[new color]}" "${m[03]}" "${#m[@]}"
declare -a n; : "${n[color]:=indexed}"; echo "${n[3]}"
"#,
        b"keep\nblue\n\npadded\n4\nindexed\n",
    );
}

#[test]
fn pushd_rotation_survives_a_failed_directory_change() {
    let w = Work::new();
    w.put("b/label", "B");
    w.output(
        r#"pushd -n absent >/dev/null; pushd "$PWD/b" >/dev/null
pushd -0 > /dev/null 2>&1; echo "$?"; popd >/dev/null; cat label"#,
        b"1\nB",
    );
}

#[test]
fn background_nested_subshell_propagates_status_without_a_spurious_err() {
    let w = Work::new();
    w.put("live", "CURRENT");
    w.put("draft", "PENDING");
    w.output(
        r#"set -E
trap 'echo BACKUP >live; rm -f draft' ERR
( (exit 7) ) &
wait "$!" || echo "handled:$?"
trap 'echo "$?:$BASH_SUBSHELL"' ERR
( (false) ) &
wait "$!" || :
( (exit 9); echo continue ) &
wait "$!""#,
        b"handled:7\n1:2\n9:1\ncontinue\n",
    );
    w.check("live", "CURRENT");
    w.check("draft", "PENDING");
}

#[test]
fn grep_whole_line_listing_does_not_accept_substrings() {
    let w = Work::new();
    w.put("a", "ab\n");
    w.put("b", "a\n");
    w.put("key", "a\n");
    w.output("grep -xl a a; echo $?; grep -FxlZ -f key a b", b"1\nb\0");
    w.output("grep -xl a a b | cat; grep -xL a a b", b"b\na\n");
}

#[test]
fn grep_trailing_context_does_not_extend_the_match_limit_or_consume_stdin() {
    let w = Work::new();
    w.put("data", "x\nhit\nhit\nhit\ny\n");
    w.output(
        "{ grep -nFm1 -A2 hit; cat; } <data",
        b"2:hit\n3-hit\n4-hit\nhit\nhit\ny\n",
    );
    w.output(
        "grep -nFm1 -A1 hit data data",
        b"data:2:hit\ndata-3-hit\n--\ndata:2:hit\ndata-3-hit\n",
    );
}

#[test]
fn zero_patterns_and_zero_sample_leave_the_input_available() {
    let w = Work::new();
    w.put("rows", "a\nb\n");
    w.put("empty", "");
    w.put("out", "old");
    w.output(
        "{ shuf -n0 -o out; grep -c -f empty; echo $?; cat; } <rows",
        b"1\na\nb\n",
    );
    w.check("out", "");
    w.output(
        "grep -v -f empty rows; grep -L -f empty rows; echo $?; grep -c -e '' rows",
        b"a\nb\nrows\n1\n2\n",
    );
}

#[test]
fn diff_uses_locale_in_brief_and_full_modes_and_honors_labels() {
    let w = Work::new();
    w.put("a", "café\n");
    w.put("b", "CAFÉ\n");
    w.output("LC_ALL=C diff -iq a b; echo $?; LC_ALL=POSIX diff -i a b >/dev/null; echo $?; LC_ALL=C.UTF-8 diff -iq a b; echo $?",b"Files a and b differ\n1\n1\n0\n");
    w.put("a", "a\0");
    w.put("b", "b\0");
    w.output(
        "diff -U0 -L L -L R a b; diff -q -L Left a b; diff -s -L L -L R a a",
        b"Binary files L and R differ\nFiles Left and b differ\nFiles L and R are identical\n",
    );
}

#[test]
fn jq_row_formats_escape_nul_in_the_interpreter_and_fast_paths() {
    let w = Work::new();
    w.put("d", r#"{"k":"a\u0000\"b","v":"x\t\\y"}"#);
    w.output("jq -r '[.k,.v] | @csv' d", b"\"a\\0\"\"b\",\"x\t\\y\"\n");
    w.output("jq -r '[.k,.v] | @tsv' d", b"a\\0\"b\tx\\t\\\\y\n");
    w.output("jq -c '[.k] | @tsv' d", b"\"a\\\\0\\\"b\"\n");
    w.output("jq -r '.k | @sh' d", b"'a\\0\"b'\n");
    w.put("raw", "a\0b,c\r\n");
    w.output(
        r#"jq -Rr 'split(",") | [.[0],.[1]] | @tsv' <raw"#,
        b"a\\0b\tc\\r\n",
    );
}

#[test]
fn jq_projected_rows_reuse_plain_fields_and_decode_escapes_once() {
    let w = Work::new();
    w.put(
        "d",
        concat!(
            r#"{"a":"x","k":"old","k":"蓝","v":-5}"#,
            "\n",
            r#"{"a":"x","k":"\u0000\"","v":0.00005}"#,
            "\n",
            r#"{"a":"y","k":"","v":true}"#,
            "\n"
        ),
    );
    w.output(
        r#"jq -r 'select(.a=="x") | [.k,.a,.v,.k,.missing] | @csv' d"#,
        "\"蓝\",\"x\",-5,\"蓝\",\n\"\\0\"\"\",\"x\",0.00005,\"\\0\"\"\",\n".as_bytes(),
    );
    w.output(
        r#"jq -r '[.k,.a,.v,.k,.missing] | @tsv' d"#,
        "蓝\tx\t-5\t蓝\t\n\\0\"\tx\t0.00005\t\\0\"\t\n\ty\ttrue\t\t\n".as_bytes(),
    );
    w.output(
        r#"jq -r '"\(.a)-\(.k)-\(.a)"' d"#,
        "x-蓝-x\nx-\0\"-x\ny--y\n".as_bytes(),
    );
}

#[test]
fn grep_distinguishes_a_final_cr_from_a_record_terminator() {
    let w = Work::new();
    w.put("lines", "key\nkey\r");
    w.put("patterns", "key\r");
    w.output("grep -xnbF key lines", b"1:0:key\n");
    w.output("grep -xF -f patterns lines", b"key\r\n");
    w.output("grep -xF -f - lines <patterns", b"key\r\n");
    w.output("grep -xv key lines", b"key\r\n");
    w.run("grep -xq key patterns", 1);
    // Put the final CR just beyond the 256 KiB input buffer.
    w.put("big", &format!("{}\nkey\r", "z".repeat(262_140)));
    w.output("grep -xF -f patterns big", b"key\r\n");
    w.run("grep -xc key big", 1);
    // Eligible for parallel counting, with a newline near each split.
    let block = "z".repeat(1023) + "\n";
    w.put("large", &format!("key\n{}key\r", block.repeat(4096)));
    w.output("grep -xcF key large", b"1\n");
    w.output("grep -xcF -f patterns large", b"1\n");
}

#[test]
fn jq_raw_files_keep_unpaired_carriage_returns() {
    let w = Work::new();
    w.put("data", "a,b\r\nx,y\r");
    let lines: &[u8] = if cfg!(windows) {
        b"\"a,b\"\n\"x,y\\r\"\n"
    } else {
        b"\"a,b\\r\"\n\"x,y\\r\"\n"
    };
    w.output("jq -Rc . data", lines);
    w.output("jq -Rnc inputs data", lines);
    w.output(
        r#"jq -Rr 'split(",") | [.[0],.[1]] | @tsv' data"#,
        if cfg!(windows) {
            b"a\tb\nx\ty\\r\n"
        } else {
            b"a\tb\\r\nx\ty\\r\n"
        },
    );
    w.put("part", "\r");
    w.put("next", "\nlast\r");
    w.output(
        "jq -Rnc '[inputs]' part next",
        b"[\"\\r\",\"\",\"last\\r\"]\n",
    );
}

#[test]
fn jq_raw_stdin_preserves_carriage_returns_and_no_phantom_last_row() {
    let w = Work::new();
    w.put("raw", "a\r\nb\n\r\nc\r");
    w.output("jq -Rc . <raw", b"\"a\\r\"\n\"b\"\n\"\\r\"\n\"c\\r\"\n");
    w.output("jq -Rr length <raw", b"2\n1\n1\n2\n");
    w.put("raw", "a\r\nb\r\n");
    w.output("jq -Rnc inputs <raw", b"\"a\\r\"\n\"b\\r\"\n");
}

#[test]
fn jq_decimal_spelling_matches_literal_exponents_for_string_keys() {
    let w = Work::new();
    w.put("d", "[0.00000001,1e-8,1E-8]");
    w.output("jq -c 'map(tostring) | unique' d", b"[\"1E-8\"]\n");
    w.put("d", "[0.000001,0.0000001000,-0.00000001,0.00005,1.50]");
    w.output("jq -c . d", b"[0.000001,1.000E-7,-1E-8,0.00005,1.50]\n");
}

#[test]
fn date_fractional_offsets_carry_borrow_and_reject_non_second_units() {
    let w = Work::new();
    w.output(
        r#"date -u -d '2024-03-01 00:00:00 UTC 0.25 seconds ago' '+%F %T.%N'
date -u -d '1970-01-01 00:00:00 UTC -0.000000001 sec' '+%s.%N'
date -u -d '1969-12-31 23:59:59.9 UTC 0.2 seconds' '+%s.%N'
date -u -d '2024-02-29 00:00:00 UTC 0.1 minutes' 2>/dev/null; echo $?"#,
        b"2024-02-29 23:59:59.750000000\n-1.999999999\n0.100000000\n1\n",
    );
}

#[test]
fn shared_stdin_and_regular_file_operands_remain_distinct() {
    let w = Work::new();
    w.put("in", "a\na\nb\nb\n");
    w.output("comm -12 - - <in; comm -12 in in", b"a\nb\na\na\nb\nb\n");
    w.output(
        "cmp -s - - 0 1 <in; echo $?; cmp -s - - 1 1 <in; echo $?",
        b"1\n0\n",
    );
}

#[test]
fn cmp_shared_offsets_preserve_the_descriptor_and_report_trouble() {
    let w = Work::new();
    w.put("in", "abcd\n");
    w.put("empty", "");
    w.output(
        "{ cmp -s - - 1 0; echo $?; cat; } <in; { cmp -s - - 1 1; echo $?; cat; } <in",
        b"0\nbcd\n0\nabcd\n",
    );
    let out = w.run("{ cmp -sn1 - - 0 1; echo $?; cat; } <in", 0);
    assert_eq!(out.stdout, b"2\nd\n");
    assert!(!out.stderr.is_empty());
    assert!(!w.run("cmp -s - - 0 1 <empty", 2).stderr.is_empty());
    w.output("printf abc | cmp -s - - 0 1", b"");
}

#[test]
fn sed_quit_and_shell_quoting_preserve_boundaries() {
    let w = Work::new();
    w.put("first", "first");
    w.put("second", "second\n");
    w.output(
        r"sed -n '2q;p' first second; echo END
sed -n '2Q;p' first second; echo END
printf '%q\n' '#start' 'mid#word' 'a #'",
        b"first\nEND\nfirstEND\n\\#start\nmid#word\na\\ #\n",
    );
    w.output(
        "sed -n '1p;1q' first; echo END; sed -n '1p;1Q' first; echo END; sed -n '1p;2q' first; echo END",
        b"first\nEND\nfirstEND\nfirstEND\n",
    );
}

#[test]
fn awk_nullable_rs_retries_and_required_matches() {
    let w = Work::new();
    w.put("in", "AxxBxxC");
    w.output(
        r#"awk 'BEGIN{RS="x*"}{printf "[%s|%s]",$0,RT}END{print NR}' in
awk 'BEGIN{RS="x+"}END{print NR}' in
printf abc | awk 'BEGIN{RS="x*"}{print $0}'"#,
        b"[|xx][|x][|xx][|x][C|]5\n3\nabc\n",
    );
    w.output(
        r#"printf abx | awk 'BEGIN{RS="x*"}{printf "[%s|%s]",$0,RT}'"#,
        b"[|x][|b][|x]",
    );
}

#[test]
fn seq_decimal_half_steps_match_long_double_rounding() {
    let w = Work::new();
    w.output(
        "seq -f '%.2f' 0.005 0.01 .105",
        b"0.00\n0.01\n0.02\n0.04\n0.04\n0.05\n0.06\n0.08\n0.09\n0.09\n0.10\n",
    );
    w.output("seq -f '%.1f' 0 0.1 0.3", b"0.0\n0.1\n0.2\n0.3\n");
    w.output(
        "seq -f '[%+08.2f]' -- -0.035 0.01 0.005",
        b"[-0000.04]\n[-0000.03]\n[-0000.02]\n[-0000.01]\n[+0000.00]\n",
    );
    w.output(
        "seq -f '%.2f' -- 0.105 -0.01 -0.005",
        b"0.10\n0.09\n0.08\n0.07\n0.06\n0.05\n0.04\n0.03\n0.02\n0.02\n0.01\n",
    );
    w.output("seq -f '%.0f' -- -2.5 1 3.5", b"-2\n-2\n-0\n0\n2\n2\n4\n");
}

#[test]
fn mapfile_hands_back_read_ahead_before_the_next_reader() {
    let w = Work::new();
    w.put("in", "a\nb\nc\nd\n");
    w.output(
        r#"{ mapfile -tn1 a; mapfile -t b; printf '%s\n' "${a[@]}" "${b[@]}"; } <in"#,
        b"a\nb\nc\nd\n",
    );
}

#[cfg(windows)]
#[test]
fn mapfile_distinguishes_speculative_and_required_locked_bytes() {
    use std::os::windows::io::{AsRawHandle, RawHandle};
    #[link(name = "kernel32")]
    extern "system" {
        fn LockFile(file: RawHandle, low: u32, high: u32, len: u32, len_high: u32) -> i32;
    }
    let w = Work::new();
    let bytes = "0123456789abcde\n".repeat(12288);
    w.put("in", &bytes);
    for offset in [65536, 65537, 98304] {
        let file = fs::File::open(w.0.join("in")).unwrap();
        // SAFETY: the handle stays open until this iteration completes.
        assert_ne!(
            unsafe { LockFile(file.as_raw_handle(), offset, 0, 1, 0) },
            0
        );
        w.output(r#"mapfile -n4096 a <in && printf %s "${a[@]}" >out"#, b"");
        w.check("out", &bytes[..65536]);
        for opts in ["", "-n8192", "-C : -c 1024"] {
            let out = w.run(&format!("mapfile {opts} a <in"), 1);
            assert!(!out.stderr.is_empty());
        }
        drop(file);
    }
    w.output(r#"mapfile a <in; echo "${#a[@]}""#, b"12288\n");
}
