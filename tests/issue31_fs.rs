//! Black-box checks for issue #31. All mutating operations run in fresh directories.
use std::fs::{self, File};
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, UNIX_EPOCH};

struct Work(PathBuf);

impl Work {
    fn new() -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "flsh-fs31-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn dir(&self, name: &str) {
        fs::create_dir_all(self.path(name)).unwrap();
    }

    fn put(&self, name: &str, bytes: &str) {
        fs::write(self.path(name), bytes).unwrap();
    }

    fn link(&self, a: &str, b: &str) {
        fs::hard_link(self.path(a), self.path(b)).unwrap();
    }

    fn check(&self, name: &str, bytes: &str) {
        assert_eq!(
            fs::read(self.path(name)).unwrap(),
            bytes.as_bytes(),
            "{name}"
        );
    }

    fn run(&self, script: &str, code: i32) -> Output {
        let output = Command::new(env!("CARGO_BIN_EXE_flash-sh"))
            .args(["-c", script])
            .current_dir(&self.0)
            .env_remove("VERSION_CONTROL")
            .env_remove("SIMPLE_BACKUP_SUFFIX")
            .env_remove("FLASH_SH_APPLET")
            .env_remove("FLASH_SH_NO_INPROC")
            .env_remove("GLOBIGNORE")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{script}: {output:?}");
        if code == 0 {
            assert!(output.stderr.is_empty(), "{script}: {output:?}");
        } else {
            assert!(!output.stderr.is_empty(), "{script}: {output:?}");
        }
        output
    }

    fn no_temps(&self) {
        for entry in fs::read_dir(&self.0).unwrap() {
            let name = entry.unwrap().file_name();
            assert!(!name.to_string_lossy().starts_with(".flsh-"), "{name:?}");
        }
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn only_numbered_backups_allow_a_second_file_with_the_same_basename() {
    for command in ["cp", "mv", "ln -f"] {
        for mode in ["", "-b", "--backup=numbered"] {
            let w = Work::new();
            w.dir("east");
            w.dir("west");
            w.dir("bin");
            w.put("east/id", "east");
            w.put("west/id", "west");
            w.put("more", "next");
            w.put("bin/id", "original");
            let numbered = mode == "--backup=numbered";
            w.run(
                &format!("{command} {mode} -t bin east/id west/id more"),
                i32::from(!numbered),
            );
            w.check("bin/more", "next");
            w.check("bin/id", if numbered { "west" } else { "east" });
            if !numbered {
                w.check("west/id", "west");
            }
            if numbered {
                w.check("bin/id.~1~", "original");
                w.check("bin/id.~2~", "east");
            } else if mode == "-b" {
                w.check("bin/id~", "original");
            }
        }
    }
    let w = Work::new();
    w.dir("one");
    w.dir("two");
    w.dir("bin");
    w.put("one/id", "source");
    w.link("one/id", "two/id");
    w.run("cp one/id two/id bin", 1);
    w.check("bin/id", "source");
    w.run("ln -f one/id one/id bin", 1);
    w.run("cp --parents one/id two/id bin", 0);
    w.check("bin/one/id", "source");
    w.check("bin/two/id", "source");
}

#[test]
fn option_errors_precede_any_output_or_prompt() {
    let w = Work::new();
    w.dir("left");
    w.dir("right");
    w.put("item", "new");
    w.put("left/item", "one");
    w.put("right/item", "two");
    for command in ["cp", "ln -f", "mv"] {
        for opt in [
            "-tleft -t right",
            "--target-directory=right -tright",
            "-t left --target-directory right",
            "-T -tright",
        ] {
            w.run(&format!("{command} {opt} item"), 1);
            w.check("left/item", "one");
            w.check("right/item", "two");
            w.check("item", "new");
        }
    }
    w.run("mv -n --backup=off item left", 1);
    w.run("printf 'yes\n' | rm --interactive= item", 1);
    w.run("ln -Tf item absent/", 1);
    w.run("ln item absent/", 1);
    assert!(!w.path("absent").exists());
    w.check("item", "new");
}

#[test]
fn explicit_and_exported_backup_options_share_the_same_rules() {
    for command in ["cp", "mv", "ln -f"] {
        let w = Work::new();
        w.put("entry", "old");
        w.put("entry~", "reserved");
        w.put("incoming", "new");
        w.run(
            &format!("export SIMPLE_BACKUP_SUFFIX=.prev; {command} -b incoming entry"),
            0,
        );
        w.check("entry~", "reserved");
        w.check("entry.prev", "old");
        w.check("entry", "new");
        w.put("other", "second");
        w.run(
            &format!("VERSION_CONTROL=numbered {command} --backup other entry"),
            0,
        );
        w.check("entry.~1~", "new");
        w.check("entry", "second");
        w.put("unused", "third");
        w.run(&format!("{command} --backup=bad unused entry"), 1);
        w.check("unused", "third");
        w.check("entry", "second");
        w.no_temps();
    }
}

#[test]
fn invalid_components_do_not_collapse_onto_a_real_file() {
    let w = Work::new();
    w.put("seed", "incoming");
    w.put("guard", "untouched");
    for path in ["missing/../guard", "seed/../guard", "guard/.", "guard/./"] {
        for cmd in ["cp seed", "mv seed", "ln -f seed", "printf wrong >"] {
            w.run(&format!("{cmd} {path}"), 1);
            w.check("guard", "untouched");
            w.check("seed", "incoming");
        }
        w.run(&format!("rm -rf {path}"), 0);
        w.check("guard", "untouched");
    }
    w.run("cp seed absent/.", 1);
    w.run("mv seed absent/.", 1);
    w.run("cp missing/../seed guard", 1);
    w.run("mv missing/../seed guard", 1);
    for op in ["<", ">", "<>", ">>"] {
        let out = w.run(&format!(": {op}missing/../guard"), 1);
        assert!(String::from_utf8_lossy(&out.stderr).contains("No such file or directory"));
        w.check("guard", "untouched");
    }
    w.run("touch missing/../guard", 1);
    w.run("mkdir missing/../unexpected", 1);
    assert!(!w.path("unexpected").exists());
    let status = w.run(
        "if test -f missing/../seed || [[ -f guard/. ]]; then echo wrong; fi",
        0,
    );
    assert!(status.stdout.is_empty());
    assert!(!w.path("absent").exists());
    w.run("rm -f 'none*' guard/ a?.unknown", 0);
    w.run("rm -rf ./", 1);
    w.check("guard", "untouched");
    w.dir("exists");
    w.run("cp seed exists/../guard", 0);
    w.check("guard", "incoming");
    w.run("mv -bT seed exists/.", 1);
    w.check("seed", "incoming");
    assert!(w.path("exists").is_dir());
}

#[test]
fn backup_names_are_siblings_and_numbers_are_not_machine_integers() {
    for cmd in ["cp", "mv", "ln -f"] {
        let w = Work::new();
        w.dir("report.cache");
        w.put("report.cache/data", "separate");
        w.put("report", "original");
        w.put("in", "first");
        w.run(&format!("{cmd} -S.cache/data in report"), 0);
        w.check("report.cache/data", "separate");
        w.check("report~", "original");
        w.check("report", "first");
        w.put("another", "second");
        w.put("report.~006~", "ignored");
        w.put("report.~3~", "old");
        w.run(&format!("{cmd} -b another report"), 0);
        w.check("report.~4~", "first");
        w.check("report.~006~", "ignored");
        w.put("report.~999999999999999999999999999999~", "big");
        w.put("report.~0~", "zero");
        w.put("third", "latest");
        w.run(&format!("{cmd} --backup=numbered third report"), 0);
        w.check("report.~1000000000000000000000000000000~", "second");
        w.check("report.~0~", "zero");
        w.check("report", "latest");
        w.no_temps();
    }
}

#[test]
fn backup_conflicts_protect_inputs_and_distinguish_independent_names() {
    let w = Work::new();
    w.dir("box");
    w.put("alpha", "first");
    w.put("beta", "second");
    w.put("box/alpha", "old");
    w.link("beta", "box/alpha~");
    w.run("cp -b alpha beta box", 0);
    w.check("box/alpha~", "old");
    w.check("box/beta", "second");
    w.check("beta", "second");
    w.run("cp -b box/alpha~ box/alpha", 1);
    w.check("box/alpha~", "old");
    w.put("other", "live");
    w.link("other", "other~");
    w.run("cp -b alpha other", 1);
    w.check("other", "live");
    w.check("other~", "live");
    w.link("alpha", "alias");
    w.run("cp -b alpha alias", 0);
    w.put("alias", "different");
    w.check("alpha", "first");
    w.check("alias~", "first");
    w.no_temps();
}

#[test]
fn archive_splits_linked_destinations_but_recreates_input_links() {
    for opt in ["-a", "--preserve=links", "-d", "--preserve=all"] {
        let w = Work::new();
        w.dir("result");
        w.put("first", "A");
        w.put("second", "B");
        w.link("first", "again");
        w.put("result/first", "old");
        w.link("result/first", "result/second");
        w.link("result/first", "snapshot");
        w.run(&format!("cp {opt} first second again result"), 0);
        w.check("snapshot", "old");
        w.check("result/first", "A");
        w.check("result/second", "B");
        w.put("result/again", "linked");
        w.check("result/first", "linked");
        w.check("first", "A");
        w.link("second", "result/later");
        w.put("later", "independent");
        w.run(&format!("cp {opt} later second result"), 0);
        w.check("second", "B");
        w.check("result/second", "B");
        w.check("result/later", "independent");
    }
}

#[test]
fn numbered_replacement_does_not_redirect_later_archive_links() {
    let w = Work::new();
    w.dir("volume");
    w.dir("notes");
    w.dir("dest");
    w.put("volume/title", "chapter");
    w.put("notes/title", "appendix");
    w.link("volume/title", "volume/related");
    w.link("volume/title", "volume/third");
    w.run(
        "cp -a --backup=numbered volume/title notes/title volume/related volume/third dest",
        0,
    );
    w.check("dest/title", "appendix");
    w.check("dest/title.~1~", "chapter");
    w.check("dest/related", "chapter");
    w.put("dest/third", "changed");
    w.check("dest/related", "changed");
    w.check("dest/title", "appendix");
}

#[test]
fn directory_types_are_checked_even_without_children() {
    let w = Work::new();
    w.dir("src/empty");
    w.dir("dst");
    w.put("dst/empty", "guard");
    w.put("src/next", "also copied");
    w.run("cp -a src/. dst", 1);
    w.check("dst/empty", "guard");
    w.check("dst/next", "also copied");
    w.run("cp -RT src/empty dst/empty", 1);
    w.run("mv -bT src/empty dst/empty", 0);
    w.check("dst/empty~", "guard");
    assert!(w.path("dst/empty").is_dir());
    w.put("src/empty", "replacement");
    w.run("mv -bT src/empty dst", 0);
    w.check("dst~/next", "also copied");
    w.check("dst", "replacement");
}

#[test]
fn hard_link_copy_preserves_peers_and_existing_files() {
    let w = Work::new();
    w.dir("src");
    w.dir("dst");
    w.put("src/a", "group");
    w.link("src/a", "src/b");
    w.put("keep", "snapshot");
    w.link("keep", "dst/b");
    w.run("cp -al src/. dst", 0);
    w.put("dst/a", "edit");
    w.check("src/a", "edit");
    w.check("dst/b", "edit");
    w.check("keep", "snapshot");
    w.put("unrelated", "guard");
    w.run("cp -l keep unrelated", 1);
    w.check("unrelated", "guard");

    // The first replacement can detach one of two links. The remaining
    // name is the last copy of the old data and -l must not clobber it.
    w.dir("pair");
    w.put("pair/a", "preserve");
    w.link("pair/a", "pair/b");
    w.run("cp -al src/a src/b pair", 1);
    w.check("pair/a", "edit");
    w.check("pair/b", "preserve");
}

#[test]
fn recursive_same_basename_keeps_directory_merge_semantics() {
    let w = Work::new();
    w.dir("primary/group");
    w.dir("secondary/group");
    w.dir("output");
    w.put("primary/group/value", "first");
    w.put("primary/group/extra", "keep");
    w.put("secondary/group/value", "second");
    w.run("cp -R primary/group secondary/group output", 0);
    w.check("output/group/value", "second");
    w.check("output/group/extra", "keep");
}

#[test]
fn interactive_answers_apply_to_the_intended_operand() {
    let w = Work::new();
    w.dir("out/clash");
    w.put("clash", "no");
    w.put("ok", "new");
    w.put("out/ok", "old");
    w.put("answers", "yes\nno\n");
    w.run("cp -ib clash ok out <answers", 1);
    w.check("out/ok", "old");
    assert!(!w.path("out/ok~").exists());
    w.dir("forbidden");
    w.put("out/forbidden", "guard");
    w.run("ln -fi forbidden ok out <answers", 1);
    w.check("out/ok", "new");
    w.check("out/forbidden", "guard");
}

#[test]
fn copy_time_is_fresh_by_default_and_preserved_after_children() {
    let w = Work::new();
    w.dir("project/sub/empty");
    w.put("project/sub/data", "payload");
    w.put("stale", "older than restore");
    w.put("existing", "discard");
    let old = UNIX_EPOCH + Duration::from_secs(990_000_000);
    for n in ["project/sub/data", "stale"] {
        File::options()
            .write(true)
            .open(w.path(n))
            .unwrap()
            .set_modified(if n == "stale" {
                old + Duration::from_secs(1000)
            } else {
                old
            })
            .unwrap();
    }
    for dst in ["existing", "created"] {
        w.run(
            &format!("cp project/sub/data {dst} && cp -u stale {dst}"),
            0,
        );
        w.check(dst, "payload");
        assert!(w.path(dst).metadata().unwrap().modified().unwrap() > old);
    }
    w.run(
        "touch -r project/sub/data project/sub/empty project/sub project",
        0,
    );
    for opt in ["-a", "-Rp", "-R --preserve=timestamps", "-R --preserve=all"] {
        w.run(&format!("cp {opt} project/. snapshot"), 0);
        w.dir("archive");
        w.run(&format!("cp {opt} --parents project/sub/data archive"), 0);
        for n in [
            "archive/project",
            "archive/project/sub",
            "snapshot",
            "snapshot/sub",
            "snapshot/sub/data",
            "snapshot/sub/empty",
        ] {
            assert_eq!(
                w.path(n).metadata().unwrap().modified().unwrap(),
                old,
                "{opt} {n}"
            );
        }
    }
}

#[test]
fn null_device_uses_its_posix_basename() {
    let w = Work::new();
    w.dir("sink");
    w.put("sink/null", "old");
    w.run("cp -b -t sink /dev/null", 0);
    w.check("sink/null", "");
    w.check("sink/null~", "old");
    // Check name resolution even on hosts without symlink privileges.
    for cmd in ["ln -s /dev/null sink/", "ln -s -t sink /dev/null", "cd sink && ln -s /dev/null"] {
        let out = w.run(cmd, 1);
        assert!(String::from_utf8_lossy(&out.stderr).contains("File exists"));
    }
}

#[test]
fn null_device_symlink_points_to_the_device() {
    use std::io::Read;
    let w = Work::new();
    let check_io = |name: &str| {
        let out = w.run(
            &format!(
                "printf discard >{name} && printf more >>{name} && \
                 cat {name} && sed -n p {name} && awk '1' {name} && wc -c <{name}"
            ),
            0,
        );
        assert_eq!(out.stdout, b"0\n");
    };
    check_io("/dev/null");
    #[cfg(windows)]
    if let Err(e) = std::os::windows::fs::symlink_file(r"\\?\NUL", w.path("probe")) {
        assert_eq!(e.raw_os_error(), Some(1314), "{e}");
        return;
    }
    w.dir("links");
    let out = w.run("ln -s /dev/null links/ && readlink links/null", 0);
    assert_eq!(out.stdout, b"/dev/null\n");
    let p = w.path("links/null");
    assert!(p.is_symlink());
    check_io("links/null");
    w.run("test -L links/null && test -e links/null && test -c links/null && \
           test -r links/null && test -w links/null", 0);
    // Compare native access to a separate system-created control link.
    // On Windows, even that link can fail with ERROR_INVALID_REPARSE_DATA.
    match fs::write(&p, b"discard") {
        Ok(()) => assert_eq!(File::open(&p).unwrap().read(&mut [0u8]).unwrap(), 0),
        #[cfg(windows)]
        Err(e) if e.raw_os_error() == Some(4392) => {
            assert_eq!(fs::write(w.path("probe"), b"control").unwrap_err().raw_os_error(), Some(4392));
            assert_eq!(fs::read_link(&p).unwrap(), fs::read_link(w.path("probe")).unwrap());
        }
        Err(e) => panic!("{e}"),
    }
    w.run("rm links/null", 0);
    assert_eq!(fs::read_dir(w.path("links")).unwrap().count(), 0);
    w.put("null", "keep");
    w.run("ln -s ../null links/null && printf me >>links/null", 0);
    w.check("null", "keepme");
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{LockFile, FILE_SHARE_READ, FILE_SHARE_WRITE};

    fn readonly_pair(w: &Work) {
        w.put("source", "incoming");
        w.put("working", "saved");
        w.link("working", "peer");
        let mut perm = w.path("working").metadata().unwrap().permissions();
        perm.set_readonly(true);
        fs::set_permissions(w.path("working"), perm).unwrap();
    }

    fn check_peer(w: &Work) {
        w.check("peer", "saved");
        assert!(w.path("peer").metadata().unwrap().permissions().readonly());
        w.no_temps();
    }

    #[test]
    fn readonly_hard_links_survive_replacement_removal_and_sharing_errors() {
        for cmd in [
            "rm -f working",
            "cp -f source working",
            "cp -a source working",
            "cp -fb source working",
            "cp --remove-destination source working",
            "mv -f source working",
            "ln -f source working",
        ] {
            let w = Work::new();
            readonly_pair(&w);
            let denial = File::options()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .open(w.path("working"))
                .unwrap();
            w.run(cmd, 1);
            drop(denial);
            check_peer(&w);
            w.check("working", "saved");
            assert!(w
                .path("working")
                .metadata()
                .unwrap()
                .permissions()
                .readonly());
            w.check("source", "incoming");
            w.run(cmd, 0);
            check_peer(&w);
            if cmd.starts_with("rm") {
                assert!(!w.path("working").exists());
            } else {
                w.check("working", "incoming");
            }
            if cmd.contains("-fb") {
                w.check("working~", "saved");
                assert!(w
                    .path("working~")
                    .metadata()
                    .unwrap()
                    .permissions()
                    .readonly());
            }
        }
        let w = Work::new();
        readonly_pair(&w);
        w.dir("nested");
        fs::rename(w.path("working"), w.path("nested/working")).unwrap();
        w.run("rm -rf nested", 0);
        check_peer(&w);
    }

    #[test]
    fn writable_force_copy_still_updates_the_existing_inode() {
        let w = Work::new();
        w.put("source", "fresh");
        w.put("working", "old");
        w.link("working", "peer");
        w.run("cp -f source working", 0);
        w.check("peer", "fresh");
        w.put("source", "next");
        let denial = File::options()
            .read(true)
            .share_mode(5)
            .open(w.path("working"))
            .unwrap();
        w.run("cp -f source working", 0);
        drop(denial);
        w.check("peer", "fresh");
        w.check("working", "next");
    }

    #[test]
    fn failure_to_move_a_locked_source_rolls_back_both_backup_names() {
        let w = Work::new();
        readonly_pair(&w);
        w.put("working~", "previous");
        let denial = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(w.path("source"))
            .unwrap();
        w.run("mv -fb source working", 1);
        drop(denial);
        w.check("source", "incoming");
        w.check("working", "saved");
        w.check("working~", "previous");
        check_peer(&w);
    }

    #[test]
    fn failed_io_is_not_retried_as_a_forced_replacement() {
        for (file, offset) in [("input", 0), ("input", 69_000), ("out", 0)] {
            let w = Work::new();
            w.put("input", &"s".repeat(150_000));
            w.put("out", "old");
            w.put("out~", "older");
            let lock = File::open(w.path(file)).unwrap();
            assert_ne!(
                unsafe { LockFile(lock.as_raw_handle(), offset, 0, 1, 0) },
                0
            );
            if file == "input" {
                for cmd in ["cp -fb input out", "cp --remove-destination input out"] {
                    w.run(cmd, 1);
                    w.check("out", "old");
                    w.check("out~", "older");
                }
            }
            w.run("cp -f input out", 1);
            drop(lock);
            w.check("out", "");
            w.check("out~", "older");
            w.no_temps();
        }
    }

    #[test]
    fn exact_windows_names_survive_directory_joins_and_generated_backups() {
        for command in ["cp", "ln -f", "mv"] {
            for tail in [".", " "] {
                let w = Work::new();
                w.dir("bin");
                w.put("bin/key", "short");
                w.put("guard", "old");
                w.put("guard.bak", "keep");
                w.put("next", "new");
                let verbatim = fs::canonicalize(&w.0).unwrap();
                fs::write(verbatim.join(format!("key{tail}")), "exact").unwrap();
                w.run(&format!("{command} 'key{tail}' bin"), 0);
                w.check("bin/key", "short");
                assert_eq!(
                    fs::read(verbatim.join("bin").join(format!("key{tail}"))).unwrap(),
                    b"exact"
                );
                w.run(&format!("{command} -b -S '.bak{tail}' next guard"), 0);
                w.check("guard.bak", "keep");
                w.check("guard", "new");
                assert_eq!(
                    fs::read(verbatim.join(format!("guard.bak{tail}"))).unwrap(),
                    b"old"
                );
            }
        }
    }

    #[test]
    fn junction_parent_is_physical_but_recursive_merges_do_not_follow_aliases() {
        let w = Work::new();
        w.dir("real/deep");
        w.dir("source/view");
        w.put("real/deep/key", "protected");
        w.put("source/view/key", "replacement");
        w.put("source/unrelated", "copy");
        w.put("real/anchor", "inside");
        w.put("anchor", "outside");
        let out = Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J", "view", "real\\deep"])
            .current_dir(&w.0)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        w.dir("real/deep/sub");
        w.put("real/deep/sub/snapshot.tmp", "protected");
        w.put("scratch.tmp", "ordinary");
        for pattern in ["**/sub/*.tmp", "**/**/snapshot.tmp", "**/*.tmp"] {
            let cmd = format!(
                r#"shopt -s globstar; for f in {pattern}; do
                    case "$f" in real/*) continue;; esac
                    rm -f -- "$f"
                done"#
            );
            w.run(&cmd, 0);
            w.check("real/deep/sub/snapshot.tmp", "protected");
        }
        assert!(!w.path("scratch.tmp").exists());
        w.run("printf changed >view/../anchor", 0);
        w.check("real/anchor", "changed");
        w.check("anchor", "outside");
        w.run("cp -a source/. .", 1);
        w.check("real/deep/key", "protected");
        w.check("unrelated", "copy");
        w.run("cp -RT source/view view", 1);
        w.run("cp -R source/view real/deep/key .", 1);
        w.check("key", "protected");
        w.check("real/deep/key", "protected");
        w.run("cp -R source/view/. view", 0);
        w.check("real/deep/key", "replacement");
        w.run("rm -f view/../anchor", 0);
        assert!(!w.path("real/anchor").exists());
        w.check("anchor", "outside");
        w.run("rm -rf view/", 1);
        w.check("real/deep/key", "replacement");
        w.run("rm -rf view", 0);
        w.check("real/deep/key", "replacement");
    }
}
