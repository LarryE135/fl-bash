//! Round 27 grep, awk and sed regressions in both shell dispatch modes.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const UTF8: &str = "C.UTF-8";

struct Work {
    dir: PathBuf,
    external: bool,
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn both(test: impl Fn(&Work)) {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    for external in [false, true] {
        let dir = std::env::temp_dir().join(format!(
            "flash-r28-gas-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        test(&Work { dir, external });
    }
}

impl Work {
    fn put(&self, name: &str, bytes: &[u8]) {
        fs::write(self.dir.join(name), bytes).unwrap();
    }

    #[track_caller]
    fn check(&self, locale: &str, script: &str, status: i32, stdout: &[u8], stderr: &[u8]) {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
        for key in [
            "FLASH_SH_APPLET",
            "FLASH_SH_ENCODED",
            "FLASH_SH_EXTRA_FDS",
            "FLASH_SH_NO_INPROC",
            "BASH_ENV",
            "POSIXLY_CORRECT",
            "GREP_COLORS",
        ] {
            cmd.env_remove(key);
        }
        if self.external {
            cmd.env("FLASH_SH_NO_INPROC", "1");
        }
        let out = cmd
            .current_dir(&self.dir)
            .env("LC_ALL", locale)
            .args(["-c", script])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let ctx = format!(
            "{script} LC_ALL={locale} external={} {out:?}",
            self.external
        );
        assert_eq!(out.status.code(), Some(status), "{ctx}");
        assert_eq!(out.stdout, stdout, "{ctx}");
        assert_eq!(out.stderr, stderr, "{ctx}");
    }

    #[track_caller]
    fn ok(&self, locale: &str, script: &str, stdout: &[u8]) {
        self.check(locale, script, 0, stdout, b"");
    }
}

#[test]
fn grep_explicit_word_boundaries_on_malformed_records() {
    both(|w| {
        w.put("i", b"a\x80b\na\xffb\na\xc3\xa9b\n");
        w.ok(UTF8, r"grep -a '\bb' i", b"a\x80b\n");
        w.ok(UTF8, r"grep -a '\Bb' i", b"a\xffb\na\xc3\xa9b\n");
        w.ok(UTF8, r"grep -aEob '\<b|a\>' i", b"0:a\n2:b\n");
        w.ok(
            UTF8,
            r"grep --line-buffered -aEob 'a\b|\bb' i",
            b"0:a\n2:b\n",
        );
        w.put("i", b"a\xffb\n");
        w.check(UTF8, r"grep -a '\bb' i", 1, b"", b"");
    });
}

#[test]
fn grep_raw_alternatives_do_not_change_unicode_wildcards() {
    both(|w| {
        w.put("p", b"\xff\n");
        w.put("i", b"\xc3\xa9\n\xff\n\x80\xff\xc3\xa9\n");
        for script in [
            "grep -aEob -e '.' -f p i",
            "grep --line-buffered -aob -f p -e '.' i",
        ] {
            w.ok(UTF8, script, b"0:\xc3\xa9\n3:\xff\n6:\xff\n7:\xc3\xa9\n");
        }
        w.put("i", "aéb\n".as_bytes());
        w.ok(UTF8, "grep -aEo -e 'a.b' -f p i", "aéb\n".as_bytes());
        w.ok("C", "grep -aEo -e '.' -f p i", b"a\n\xc3\n\xa9\nb\n");
    });
}

#[test]
fn grep_nonmatching_malformed_lines_do_not_hide_text() {
    both(|w| {
        w.put("i", b"a\n\xff\n");
        for script in [
            "grep -E a i",
            "grep -IE a i",
            "grep --line-buffered -I a i",
            "cat i | grep -I a",
        ] {
            w.ok(UTF8, script, b"a\n");
        }
        w.put("i", b"\xff\na\na\xff\n");
        w.check(
            UTF8,
            "grep a i",
            0,
            b"a\n",
            b"grep: i: binary file matches\n",
        );
        w.ok(UTF8, "grep -I a i", b"a\n");
        w.ok(UTF8, "grep -o a i", b"a\na\n");
    });
}

#[test]
fn grep_limited_matches_probe_past_64_kib() {
    both(|w| {
        let mut data = b"hit\n".to_vec();
        data.extend_from_slice(&b"x\n".repeat(32766));
        data.extend_from_slice(b"\0z\n");
        w.put("i", &data);
        w.check(
            "C",
            "grep -m1 hit i",
            0,
            b"",
            b"grep: i: binary file matches\n",
        );
        w.ok("C", "grep -am1 hit i", b"hit\n");
    });
}

#[test]
fn grep_c_locale_word_output_keeps_successful_status() {
    both(|w| {
        w.put("i", b"a\xffb\n");
        w.ok(
            "C",
            "grep -aEow '[a-z]+' i",
            if cfg!(windows) { b"" } else { b"a\nb\n" },
        );
        w.ok("C", "grep -aEw '[a-z]+' i", b"a\xffb\n");
        w.ok(UTF8, "grep -aEow '[a-z]+' i", b"a\nb\n");
    });
}

#[test]
fn awk_symtab_aliases_globals_and_ignores_local_shadowing() {
    both(|w| {
        w.ok(
            "C",
            r#"awk 'BEGIN{a=1;SYMTAB["a"]=3;print a,SYMTAB["a"],("a" in SYMTAB),("z" in SYMTAB)}'"#,
            b"3 3 1 0\n",
        );
        w.ok("C", r#"awk 'function f(a){SYMTAB["a"]+=2;print a,SYMTAB["a"]} BEGIN{SYMTAB["a"]=3;print a;f(9);k="a";print SYMTAB[k]++;print ++SYMTAB[k],a}'"#, b"3\n9 5\n5\n7 7\n");
        w.ok(
            "C",
            r#"awk 'BEGIN{a="abc";k[1]="a";i=1;sub(/a/,"A",SYMTAB[k[i++]]);print a,i}'"#,
            b"Abc 2\n",
        );
        w.check(
            "C",
            r#"awk 'BEGIN{a=1;SYMTAB["unknown"]=1;print a}'"#,
            2,
            b"",
            b"awk: fatal: cannot assign to arbitrary elements of SYMTAB\n",
        );
    });
}

#[test]
fn awk_symtab_specials_keep_gawk_runtime_settings() {
    both(|w| {
        w.ok("C", r#"awk 'BEGIN{SYMTAB["OFS"]=",";print OFS,1,2;OFS=":";print OFS,1,2;SYMTAB["OFS"]="|";print SYMTAB["OFS"],1,2}'"#, b", 1 2\n::1:2\n|:1:2\n");
        w.put("i", b"a,b\n");
        w.ok(
            "C",
            r#"awk 'BEGIN{SYMTAB["FS"]=","}{SYMTAB["NF"]=3;print FS,NF,SYMTAB["NF"],$0}' i"#,
            b", 1 1 a,b\n",
        );
    });
}

#[test]
fn awk_fieldwidths_and_split_use_the_original_input_units() {
    both(|w| {
        w.put("i", b"\xf4\x8f\xbe\x80Z\n\x80Z\n");
        let fields: &[u8] = if cfg!(windows) {
            b"\xf4\x8f\xbe \x80Z\n\x80 Z\n"
        } else {
            b"\xf4\x8f\xbe\x80 Z\n\x80 Z\n"
        };
        w.ok(
            UTF8,
            r#"awk 'BEGIN{FIELDWIDTHS="1 *"}{print $1,$2}' i"#,
            fields,
        );
        w.put("i", b"\xf4\x8f\xbe\x80,Z\n");
        let split: &[u8] = if cfg!(windows) {
            b"4 \xf4\x8f\xbe \x80\n"
        } else {
            b"3 \xf4\x8f\xbe\x80 ,\n"
        };
        w.ok(UTF8, r#"awk '{print split($1,a,""),a[1],a[2]}' i"#, split);
        w.ok(UTF8, r#"awk 'BEGIN{FS=""}{print NF,$1,$2}' i"#, split);
        w.ok(
            "C",
            r#"awk '{print split($1,a,""),a[1],a[2]}' i"#,
            b"6 \xf4 \x8f\n",
        );
    });
}

#[test]
fn awk_extrema_compare_original_bytes_across_read_boundaries() {
    both(|w| {
        for other in ["é".as_bytes(), "\u{10ff80}".as_bytes()] {
            let mut data = Vec::new();
            for (key, boundary) in [(b'a', 65536), (b'b', 262144), (b'c', 1048576)] {
                data.extend_from_slice(&[key, b',', 0x80, b'\n', b'z', b',', b'0', b',']);
                data.resize(boundary - 4, b'x');
                data.extend_from_slice(&[b'\n', key, b',']);
                assert_eq!(data.len(), boundary - 1);
                data.extend_from_slice(other);
                data.push(b'\n');
            }
            w.put("i", &data);
            for locale in ["C", UTF8] {
                for (op, value) in [("<", b"\x80".as_slice()), (">", other)] {
                    let expected = [value, b" ", value, b" ", value, b"\n"].concat();
                    for prefix in ["", "0{} "] {
                        let script = format!(
                            r#"awk -F, '{prefix}{{if(!($1 in m)||$2{op}m[$1])m[$1]=$2}}END{{print m["a"],m["b"],m["c"]}}' i"#
                        );
                        w.ok(locale, &script, &expected);
                    }
                }
            }
        }
        w.put("i", b"k,\x80\nk,\xc3\xa9\n");
        for prefix in ["", "0{} "] {
            let script = format!("awk -F, '{prefix}{{if(NR==1||$2>m)m=$2}}END{{print m}}' i");
            w.ok(UTF8, &script, b"\xc3\xa9\n");
        }
    });
}

#[test]
fn awk_unicode_patterns_skip_malformed_bytes() {
    both(|w| {
        w.put("i", b"\x80,Z\n");
        w.ok(UTF8, r#"awk '{print gsub(/./,"_"),$0}' i"#, b"2 \x80__\n");
        w.ok(UTF8, r#"awk '{print gensub(/./,"_","g")}' i"#, b"\x80__\n");
        w.ok(
            UTF8,
            r#"awk 'BEGIN{FPAT="[^,]+"}{print NF,$1,$2}' i"#,
            b"1 Z \n",
        );
        w.ok(
            UTF8,
            r#"awk '{print patsplit($0,a,/[^,]+/),a[1]}' i"#,
            b"1 Z\n",
        );
        w.ok(
            UTF8,
            r#"awk '{print match($0,/./),RSTART,RLENGTH}' i"#,
            b"2 2 1\n",
        );
        w.ok("C", r#"awk '{print gsub(/./,"_"),$0}' i"#, b"3 ___\n");
        w.put("i", b"\xc3\xa9\xffZ\n");
        w.ok(
            UTF8,
            r#"awk '{print gsub(/[^,]+/,"_"),$0}' i"#,
            b"2 _\xff_\n",
        );
    });
}

#[test]
fn awk_field_assignment_preserves_the_missing_type() {
    both(|w| {
        w.put("i", b"a\n");
        w.ok("C", r#"awk '{$2=$3;print typeof($2),NF,$0;$1=$2;print typeof($1);$2="";print typeof($2)}' i"#, b"unassigned 2 a \nunassigned\nstring\n");
    });
}

#[test]
fn sed_late_extended_option_does_not_rewrite_or_back_up_input() {
    both(|w| {
        w.put("i", b"KEEP\n");
        fs::hard_link(w.dir.join("i"), w.dir.join("witness")).unwrap();
        w.put("prog", b"s/(.).*/\\1/\n");
        let quote = if cfg!(windows) { "'" } else { "\x60" };
        for (script, location) in [
            (r"sed -i -e 's/(.).*/\1/' -E i", "-e expression #1, char 11"),
            ("sed -i.bak -f prog -E i", "file prog line 2"),
            (
                "sed --in-place=.bak --file=prog --regexp-extended i",
                "file prog line 2",
            ),
        ] {
            let error =
                format!("sed: {location}: invalid reference \\1 on {quote}s' command's RHS\n");
            w.check("C", script, 1, b"", error.as_bytes());
            assert_eq!(fs::read(w.dir.join("i")).unwrap(), b"KEEP\n");
            assert!(!w.dir.join("i.bak").exists());
        }
        // Rewriting the second hard link verifies the original file was never replaced.
        w.put("witness", b"KIND\n");
        assert_eq!(fs::read(w.dir.join("i")).unwrap(), b"KIND\n");
        w.ok("C", "sed -i -E -f prog i", b"");
        assert_eq!(fs::read(w.dir.join("i")).unwrap(), b"K\n");
    });
}

#[test]
fn sed_dialects_follow_script_position_through_blocks_and_cache() {
    both(|w| {
        w.put("i", b"(a) a\n");
        w.ok(
            "C",
            "sed -e '{' -e 's/(a)/x/g' -E -e 's/(a)/y/g' -e '}' i",
            b"x y\n",
        );
        w.ok(
            "C",
            r"printf '(a) a\n' | sed -r -e 's/(a)/x/g'; printf '(a) a\n' | sed -e 's/(a)/x/g' -r",
            b"(x) x\nx a\n",
        );
    });
}

#[test]
fn sed_c_locale_case_mapping_preserves_non_ascii_bytes() {
    both(|w| {
        w.put("i", b"\x80a\x90\n");
        // Matches GNU sed 4.10 and the locked round20_check_engines C-locale contract.
        w.ok("C", r"sed 's/./\U&/g' i", b"\x80A\x90\n");
        w.ok("C", r"sed -u 's/.*/\u&/' i", b"\x80a\x90\n");
        w.ok(UTF8, r"sed 's/./\U&/g' i", b"\x80A\x90\n");
    });
}
