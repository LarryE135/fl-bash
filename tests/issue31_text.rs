//! Regression tests for #31. Each command gets fresh, local test data.
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Work(PathBuf);

impl Work {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let base = std::env::temp_dir().join(format!(
            "flash-text-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&base).unwrap();
        Self(base)
    }

    fn write(&self, name: &str, bytes: impl AsRef<[u8]>) {
        fs::write(self.0.join(name), bytes).unwrap();
    }

    fn check(&self, name: &str, bytes: impl AsRef<[u8]>) {
        assert_eq!(
            fs::read(self.0.join(name)).unwrap(),
            bytes.as_ref(),
            "{name}"
        );
    }

    fn link(&self, from: &str, to: &str) {
        fs::hard_link(self.0.join(from), self.0.join(to)).unwrap();
    }

    fn run(&self, script: &str, status: i32, expected: impl AsRef<[u8]>) {
        let out = Command::new(env!("CARGO_BIN_EXE_flash-sh"))
            .env_remove("FLASH_SH_APPLET")
            .env("LC_ALL", "C.UTF-8")
            .current_dir(&self.0)
            .args(["-c", script])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(status), "{script}: {out:?}");
        assert_eq!(out.stdout, expected.as_ref(), "{script}: {out:?}");
        assert_eq!(
            out.stderr.is_empty(),
            status == 0 || status == 7,
            "{script}: {out:?}"
        );
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn sed_numeric_start_survives_skipped_commands() {
    let w = Work::new();
    let doc = "title\none\ntwo\nstop\nthree\nstop\n";
    w.write("log", doc);
    w.run("sed -ni.prev '1d;1,/^stop$/p' log", 0, "");
    w.check("log", "one\ntwo\nstop\n");
    w.check("log.prev", doc);
    for (expr, expected) in [
        ("1b;1,+2p", "one\ntwo\nstop\n"),
        ("1n;1,~3p", "one\ntwo\n"),
        ("1!{1,$p;}", "one\ntwo\nstop\nthree\nstop\n"),
        ("1d;1,1p", ""),
        ("1d;1,~p", "one\n"),
        ("0,/two/p", "title\none\ntwo\n"),
        ("1d;1p", ""),
    ] {
        w.run(&format!("sed -n '{expr}' log.prev"), 0, expected);
    }
    w.write("records", b"a\0b\0c\0");
    w.write("rules", b"1d\n1,$!d\n");
    w.run("sed -zi -f - records <rules", 0, "");
    w.check("records", b"b\0c\0");

    let block = "0123456789abcde\n".repeat(8192);
    w.write("large", format!("{block}next\nlast"));
    w.run("sed -n '2,8192p' large", 0, &block[16..]);
    w.run("sed -n '8192,8193p;8193q 7' large", 7, "0123456789abcde\nnext\n");
    w.run("sed -n '8193,$p' large", 0, "next\nlast");
}

#[test]
fn sed_quit_status_and_output_lifetime() {
    let w = Work::new();
    w.write("one", "aa\nab\nac\n");
    w.write("two", "ba\nbb\n");
    w.write("two.old", "preserved");
    w.run("sed -i.old '/ab/q7' one two missing", 7, "");
    w.check("one.old", "aa\nab\nac\n");
    w.check("one", "aa\nab\n");
    w.check("two", "ba\nbb\n");
    w.check("two.old", "preserved");
    w.run("sed -s '2Q7' one two", 7, "aa\n");
    w.run("sed -ni '1p;1q' one two", 0, "");
    w.check("one", "aa\n");
    w.check("two", "ba\nbb\n");
    w.write("one", "a");
    w.write("two", "b");
    w.run("sed -ns -e 'W result' -e 's/a/A/w result' one two", 0, "");
    w.check("result", "a\nA\nb");
    w.run("sed -i 'w result' one two", 0, "");
    w.check("result", "a\nb");
    w.run("sed -s n one two", 0, "a\nb");
}

#[test]
fn sed_invalid_scripts_do_not_start_edits() {
    let w = Work::new();
    w.write("a", "first\nsecond\n");
    w.write("a.b", "saved");
    for expr in [
        "dd",
        "1p2d",
        "1d 2d",
        "hs/a/z/",
        "ld",
        "Q-1",
        "q7x",
        "qbad",
        "1d;r",
        "1d;R",
        "w",
        "s/a/q/w",
        "1d;:",
        "1:loop",
        "séaézé",
        "yéabéxyé",
        "/e/s//x/I",
        "/e/s//x/M",
    ] {
        w.run(&format!("sed -i.b '{expr}' a"), 1, "");
        w.check("a", "first\nsecond\n");
        w.check("a.b", "saved");
    }
    w.write("bad", "1d\npp\n");
    w.run("sed -i.b -f bad a", 1, "");
    w.run("sed -i.b -f absent a", 4, "");
    w.run("sed -i.b 'w absent/output' a", 4, "");
    w.check("a", "first\nsecond\n");
    w.check("a.b", "saved");
}

#[test]
fn sed_backup_renames_and_fatal_errors() {
    let w = Work::new();
    w.write("doc", "source\n");
    w.write("before-doc", "archive\n");
    w.link("before-doc", "old");
    w.link("doc", "peer");
    w.run("sed -i'before-*' 's/source/done/' doc", 0, "");
    w.check("doc", "done\n");
    w.check("old", "archive\n");
    w.write("peer", "changed");
    w.check("before-doc", "changed");
    w.link("doc", "doc.save");
    w.run("sed -i.save 's/done/next/' doc", 0, "");
    w.check("doc.save", "done\n");
    w.check("doc", "next\n");
    fs::create_dir(w.0.join("doc.blocked")).unwrap();
    w.run("sed -i.blocked 'd' doc old", 4, "");
    w.check("doc", "next\n");
    w.check("old", "archive\n");
    assert!(!w.0.join("old.blocked").exists());
    w.run("sed -i.sav 's/next/before/' doc doc.blocked old", 4, "");
    w.check("doc.sav", "next\n");
    w.check("doc", "before\n");
    w.check("old", "archive\n");
    assert!(!w.0.join("old.sav").exists());
    w.write("doc", "next\n");
    w.run("sed -i '*' doc", 1, "");
    w.run("sed -i'*' 's/x/w/' doc", 0, "");
    w.check("doc", "newt\n");
}

#[test]
fn sed_record_boundaries_and_unbuffered_input() {
    let w = Work::new();
    w.write("records", b"a\0b\0");
    w.write("more", b"first\npart\0last");
    w.run("sed -z -e 'R more' -e d records", 0, b"first\npart\0last");
    w.run("sed '0r more' records", 0, b"first\npart\0lasta\0b\0");
    w.run("sed '1r missing' records", 0, b"a\0b\0");
    w.write("lines", "a\nb\nc\n");
    w.run(
        "{ sed -un '1p;1q'; echo rest; cat; } <lines",
        0,
        "a\nrest\nb\nc\n",
    );
    w.run(
        "printf 'a\\nb\\n' | { sed --unbuffered '1Q'; cat; }",
        0,
        "b\n",
    );
    w.run(
        "printf 'alpha\\nbeta\\n' | { sed -u 1q; cat; }",
        0,
        "alpha\nbeta\n",
    );
    w.write("word", "é\n");
    w.run("LC_ALL=C sed 's/./Z/g' word", 0, "ZZ\n");
    w.run("LC_ALL=C sed 's/[^x]/Z/g' word", 0, "ZZ\n");
    w.run("sed 's/./Z/g' word", 0, "Z\n");
}

#[test]
fn split_never_truncates_the_input() {
    for flags in ["-l1", "-b2", "-C2", "-n2", "-nl/2", "-nr/2", "-e -nr/2"] {
        let w = Work::new();
        let data = "a\nb\nc\nd\n";
        w.write("paa", data);
        w.run(&format!("split {flags} paa p"), 1, "");
        w.check("paa", data);
        assert!(!w.0.join("pab").exists());
        w.link("paa", "qab");
        w.run(&format!("split {flags} - q <paa"), 1, "");
        w.check("paa", data);
        w.check("qab", data);
        w.check(
            "qaa",
            if flags == "-n2" || flags == "-nl/2" {
                "a\nb\n"
            } else {
                "a\n"
            },
        );
        w.link("paa", "part00.txt");
        w.run(
            &format!("split -d --additional-suffix=.txt {flags} paa part"),
            1,
            "",
        );
        w.check("part00.txt", data);
        w.check("paa", data);
    }
    let w = Work::new();
    w.write("ok", "a\nb\nc\n");
    w.write("saa", "overwritten");
    w.run("split -nr/4 ok s", 0, "");
    for (name, bytes) in [("saa", "a\n"), ("sab", "b\n"), ("sac", "c\n"), ("sad", "")] {
        w.check(name, bytes);
    }
}

#[test]
fn sort_rejects_invalid_options_before_opening_output() {
    let w = Work::new();
    let rows = "part8\npart4\npart30\n";
    w.write("rows", rows);
    w.write("other", "preserve");
    w.link("rows", "alias");
    for args in [
        "-nuV",
        "-ngu",
        "-nMu",
        "-gh",
        "-Vh",
        "-ni",
        "-dn",
        "--numeric-sort --version-sort",
        "--sort=month --sort=numeric",
        "-k1n,1V",
        "-t: --field-separator=,",
        "-oother",
        "--output=other",
        "-c",
        "-C",
        "-mc",
        "-cC",
        "-S invalid",
        "-S1Qx",
        "-Sb",
        "-S1p",
        "-S1e",
        "--buffer-size=x",
        "--parallel=0",
        "--parallel=",
        "--parallel bad",
        "--parallell=2",
        "--temporary-directoryy=temp",
        "--key=18446744073709551616",
    ] {
        w.run(&format!("sort {args} -o alias rows"), 2, "");
        w.check("rows", rows);
        w.check("other", "preserve");
    }
    for arg in [
        "-S",
        "-T",
        "--parallel",
        "--buffer-size",
        "--temporary-directory",
    ] {
        w.run(&format!("sort -o rows rows {arg}"), 2, "");
        w.check("rows", rows);
    }
    w.run("sort -o rows --parallel rows", 2, "");
    w.run("sort -o rows -S rows", 2, "");
    w.check("rows", rows);
    w.run(
        "sort --parallel=1 -S 2M -T . -o rows --output=rows -V -V rows",
        0,
        "",
    );
    w.check("rows", "part4\npart8\npart30\n");
    w.run("sort --sort=numeric --sort=numeric -u rows", 0, "part4\n");
    w.run(
        "sort -fM -k1n -k1V -t: -t: rows",
        0,
        "part4\npart8\npart30\n",
    );
    w.run("sort -cC rows", 2, "");
}

#[test]
fn sort_checks_file_lists_and_empty_files() {
    let w = Work::new();
    w.write("input", "c\na\n");
    w.write("output", "old");
    for raw in ["", "\0", "input\0\0", "-\0", "input\0-\0", "input\0no-such"] {
        w.write("names", raw);
        for flag in ["", "-f", "-n", "-k1", "-u", "-m"] {
            w.run(&format!("sort {flag} --files0-from=names -o output"), 2, "");
            w.check("output", "old");
        }
        w.run("sort -o output --files0-from=- <names", 2, "");
        w.check("output", "old");
    }
    w.write("names", "input\0input");
    w.run("sort --files0-from names -o output", 0, "");
    w.check("output", "a\na\nc\nc\n");
    w.write("blank", "");
    w.write("names", "blank\0");
    w.run("sort --files0-from=- -o output <names", 0, "");
    w.check("output", "");
}

#[test]
fn sort_keys_are_not_trimmed_or_rounded_twice() {
    let w = Work::new();
    w.write("input", "a  \na \na\na\t\n");
    w.run("sort -u -k2,2 -o input input", 0, "");
    w.check("input", "a\na\t\na \na  \n");
    w.run("sort -cu -k2 input", 0, "");
    w.run("sort -ub -k2 input", 0, "a\n");
    w.write("input", "ax:1\na x:1\na\tx:1\n");
    for keys in ["-k1.2b,1 -k2", "-k2 -k1.2b,1", "-k1.2b,1 -k2 -k2"] {
        w.run(
            &format!("sort -u -t: {keys} input"),
            0,
            "a\tx:1\na x:1\nax:1\n",
        );
    }
    w.write("input", b"a \0a\0");
    w.run("sort -zu -k2 input", 0, b"a\0a \0");
    let numbers = "9223372036854775808\n9223372036854775807\n1.000000000000000002\n1.000000000000000001\n10e-1\n1.00\n";
    w.write("input", numbers);
    w.run("sort -gu -o input input", 0, "");
    w.check("input", "10e-1\n1.000000000000000001\n1.000000000000000002\n9223372036854775807\n9223372036854775808\n");
}

#[test]
fn join_validates_operands_and_splits_nul_records() {
    let w = Work::new();
    w.write("left", "k val\n");
    w.write("right", "k ref\n");
    for args in [
        "-1 1 -1 2",
        "-j 1 -1 2",
        "-2 1 -j 2",
        "-t: -t,",
        "-e x -e y",
        "-o '0,,2.2'",
        "-o '0,1.2,'",
    ] {
        w.run(&format!("join {args} left right"), 1, "");
    }
    w.run("join -a1 -a2 - - <left", 1, "");
    w.run(
        "join -e x -e x -1 1 -j 1 -o 0 1.2 2.2 left right",
        0,
        "k val ref\n",
    );
    w.write("left", "val k\n");
    w.run("join -j1 2 left right", 0, "k val ref\n");
    w.write("left", "k\nval\0k val2\0");
    w.write("right", "k \nref\0");
    w.run("join -z left right", 0, b"k val ref\0k val2 ref\0");
    w.write("left", "k\0val\n");
    w.write("right", "k\0ref\n");
    w.run("join -t '\\0' left right", 0, b"k\0val\0ref\n");
}

#[test]
fn cut_empty_final_field_and_byte_offsets() {
    let w = Work::new();
    w.write("data", "ok:1\0:");
    for spec in ["-f1", "-f1,4", "-f1,65", "--complement -f2-"] {
        w.run(&format!("cut -z -d: {spec} data"), 0, b"ok\0\0");
    }
    w.run("cut -zs -d: -f1 data", 0, b"ok\0");
    w.run("cut -z -d: -f2 data", 0, b"1\0");
    w.run("cut -zs -d: -f2 data", 0, b"1\0\0");
    w.write("data", "áx\nâx\n");
    w.run("cut -c1 data", 0, b"\xc3\n\xc3\n");
    w.run("uniq -u -s1 data", 0, "áx\nâx\n");
    w.run("LC_ALL=C.utf8 uniq -w1 data", 0, "áx\n");
    w.run("LC_ALL=en_US.UTF-8 uniq -s1 data", 0, "áx\n");
    w.run("LC_ALL=en_US.UTF-8 cut -c1 data", 0, "á\nâ\n");
}

#[test]
fn repeated_outputs_tr_and_base64() {
    let w = Work::new();
    w.write("only", "value\n");
    w.run("shuf -o out --output=out only", 0, "");
    w.check("out", "value\n");
    w.run("shuf -o out -o only only", 1, "");
    w.run("tr a-z '[Q* ]' <only", 1, "");
    w.run("tr a-z '[Q*]' <only", 0, "QQQQQ\n");
    w.write("encoded", "Zh==\nZm9=\n");
    w.run("base64 -d encoded", 0, "ffo");
    w.run("base64 -D encoded", 1, "");
    w.run("printf 'Zh==' | base64 -d", 0, "f");
}

#[test]
fn shared_input_offsets_and_broken_pipe() {
    let w = Work::new();
    w.write("in", "one\ntwo\nthree\n");
    w.run("{ head -c4; wc -c; cat; } <in", 0, "one\n10\n");
    w.write("rows", "a\na\nb\n");
    w.link("rows", "copy");
    w.run("uniq - copy <rows", 0, "");
    w.check("rows", "a\nb\n");
    w.write("many", "y\n".repeat(300_000));
    w.run(
        r#"set -o pipefail; cat many | sed -n p | head -1; echo "$?/${PIPESTATUS[1]}""#,
        0,
        "y\n141/141\n",
    );
    for expr in ["-n p", "p", "n", "'$!p'"] {
        w.run(
            &format!("sed {expr} many | head -n1; echo \"${{PIPESTATUS[0]}}\""),
            0,
            "y\n141\n",
        );
    }
}

#[test]
fn sed_unbuffered_emits_without_waiting_for_another_record() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    use std::sync::mpsc;
    use std::time::Duration;
    let w = Work::new();
    let mut child = Command::new(env!("CARGO_BIN_EXE_flash-sh"))
        .current_dir(&w.0)
        .env_remove("FLASH_SH_APPLET")
        .args(["-c", "sed -u 's/before/after/'"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (sender, receiver) = mpsc::channel();
    let stdout = child.stdout.take().unwrap();
    let thread = std::thread::spawn(move || {
        let mut line = String::new();
        BufReader::new(stdout).read_line(&mut line).unwrap();
        let _ = sender.send(line);
    });
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"before\n")
        .unwrap();
    let got = receiver.recv_timeout(Duration::from_secs(5));
    drop(child.stdin.take());
    let status = child.wait().unwrap();
    thread.join().unwrap();
    assert_eq!(got.unwrap(), "after\n");
    assert!(status.success());
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::fs::{File, OpenOptions};
    use std::io::{Read, Seek, SeekFrom};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::{AsRawHandle, RawHandle};

    #[link(name = "kernel32")]
    extern "system" {
        fn LockFile(file: RawHandle, low: u32, high: u32, len: u32, len_high: u32) -> i32;
    }

    fn hold(w: &Work, name: &str, sharing: u32) -> File {
        OpenOptions::new()
            .read(true)
            .share_mode(sharing)
            .open(w.0.join(name))
            .unwrap()
    }

    fn lock(w: &Work, name: &str, offset: u32) -> File {
        // Verify open succeeds and the byte, not the open, is denied.
        let handle = hold(w, name, 7);
        assert_ne!(
            unsafe { LockFile(handle.as_raw_handle(), offset, 0, 1, 0) },
            0
        );
        let mut other = File::open(w.0.join(name)).unwrap();
        other.seek(SeekFrom::Start(offset.into())).unwrap();
        assert_eq!(other.read(&mut [0]).unwrap_err().raw_os_error(), Some(33));
        handle
    }

    fn original(w: &Work, content: &str) {
        w.check("in", content);
        w.check("in.bak", "older\n");
        w.check("later", "second\n");
        assert!(!w.0.join("later.bak").exists());
        assert!(!fs::read_dir(&w.0).unwrap().any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".sed-")));
    }

    #[test]
    fn write_and_final_flush_must_succeed_before_editing() {
        for expr in ["w sink", "W sink", "1w sink", "$w sink", "s/a/z/w sink"] {
            let w = Work::new();
            let content = "a sequence\n".repeat(20_000);
            w.write("in", &content);
            w.write("later", "second\n");
            w.write("in.bak", "older\n");
            w.write("sink", "target");
            let locked = lock(&w, "sink", 0);
            w.run(&format!("sed -i.bak -e '{expr}' -e d in later"), 4, "");
            drop(locked);
            original(&w, &content);
        }
        let w = Work::new();
        w.write("in", "abc\n");
        w.write("sink", "target");
        for (cmd, rc) in [
            ("sed -u -i -e 'w sink' -e d in", 4),
            ("sed -n -e 'w sink' -e q7 in", 4),
            ("sed -n p in >sink", 4),
            ("sort in >sink", 2),
            ("wc -l in >sink", 1),
            ("cat in >sink", 1),
            ("head -1 in >sink", 1),
            ("tail -1 in >sink", 1),
            ("nl in >sink", 1),
            ("cut -b1 in >sink", 1),
            ("uniq in sink", 1),
            ("tr a A <in >sink", 1),
            ("base64 in >sink", 1),
        ] {
            w.write("sink", "target");
            let locked = lock(&w, "sink", 0);
            w.run(cmd, rc, "");
            drop(locked);
            w.check("in", "abc\n");
        }
        w.run("sed -i.bak -e 'w sink' -e d in", 0, "");
        w.check("in", "");
        w.check("in.bak", "abc\n");
        w.check("sink", "abc\n");
    }

    #[test]
    fn read_faults_and_failed_renames_preserve_backups() {
        let w = Work::new();
        let content = "a row here\n".repeat(30_000);
        w.write("in", &content);
        w.write("later", "second\n");
        w.write("in.bak", "older\n");
        for offset in [0, 80_000, 270_000] {
            let held = lock(&w, "in", offset);
            w.run("sed -i.bak 's/row/line/' in later", 4, "");
            w.run("sed -ni.bak 1p in later", 4, "");
            w.run("wc -c <in", 0, "330000\n");
            drop(held);
            original(&w, &content);
        }
        for name in ["in", "in.bak"] {
            let held = hold(&w, name, 3);
            w.run("sed -i.bak d in later", 4, "");
            drop(held);
            original(&w, &content);
        }
        let held = hold(&w, "in.bak", 5);
        w.run("sed -i.bak d in", 0, "");
        drop(held);
        w.check("in.bak", &content);
        w.check("in", "");
    }

    #[test]
    fn wc_keeps_counts_before_a_read_failure() {
        let w = Work::new();
        w.write("log", "row\n".repeat(10_240));
        w.write("one", "extra\n");
        let _held = lock(&w, "log", 16 * 1024);
        w.run("wc -l <log", 1, "4096\n");
        w.run("wc -l log", 1, "4096 log\n");
        w.run(
            &format!("wc -l --total=only log{}", " one".repeat(32)),
            1,
            "4128\n",
        );
    }

    #[test]
    fn auxiliary_reads_distinguish_missing_from_locked() {
        let w = Work::new();
        w.write("in", "first\n");
        w.write("later", "second\n");
        w.write("in.bak", "older\n");
        w.write("part", "data\n".repeat(32_000));
        for offset in [0, 75_000] {
            let held = lock(&w, "part", offset);
            w.run("sed -i.bak '1r part' in later", 4, "");
            w.run("sed -i.bak '1r /dev/stdin' in later <part", 4, "");
            if offset == 0 {
                w.run("sed '1r part' in", 4, "first\n");
                w.run("sed -i.bak '1R part' in later", 4, "");
            }
            drop(held);
            original(&w, "first\n");
        }
        w.run("sed -i '1R part' in", 0, "");
        w.check("in", "first\ndata\n");
    }

    #[test]
    fn dotted_and_spaced_suffixes_keep_their_exact_paths() {
        let w = Work::new();
        w.write("doc.bak", "saved");
        for suffix in [".bak.", ".bak "] {
            w.write("doc", "abc");
            w.run(&format!("sed '-i{suffix}' 's/b/c/' doc"), 0, "");
            w.check("doc", "acc");
            w.check("doc.bak", "saved");
            let exact = fs::canonicalize(&w.0).unwrap().join(format!("doc{suffix}"));
            assert_eq!(fs::read(&exact).unwrap(), b"abc");
            fs::remove_file(exact).unwrap();
        }
    }

    #[test]
    fn readonly_edits_preserve_peers_and_attributes() {
        for flag in ["-i", "-i.bak"] {
            let w = Work::new();
            w.write("doc", "initial\n");
            w.link("doc", "other");
            let mut perms = fs::metadata(w.0.join("doc")).unwrap().permissions();
            perms.set_readonly(true);
            fs::set_permissions(w.0.join("doc"), perms).unwrap();
            let held = hold(&w, "doc", 3);
            w.run(&format!("sed {flag} d doc"), 4, "");
            drop(held);
            w.check("doc", "initial\n");
            w.check("other", "initial\n");
            assert_eq!(fs::read_dir(&w.0).unwrap().count(), 2);
            w.run(&format!("sed {flag} 's/initial/changed/' doc"), 0, "");
            w.check("doc", "changed\n");
            w.check("other", "initial\n");
            if flag == "-i.bak" {
                w.check("doc.bak", "initial\n");
            }
            for name in ["doc", "other"] {
                let path = w.0.join(name);
                let mut perms = fs::metadata(&path).unwrap().permissions();
                assert!(perms.readonly());
                perms.set_readonly(false);
                fs::set_permissions(path, perms).unwrap();
            }
        }
    }
}
