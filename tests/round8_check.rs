//! Read-only and inspect reports must match the one-shot FSC1 responses.
use std::io::Write;
use std::process::{Command, Stdio};

fn report(script: &str, mode: u8, standby: bool) -> (i32, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
    let mut input = Vec::new();
    if standby {
        command.arg("--standby");
        input.extend_from_slice(b"FSC1");
        input.push(mode);
        input.extend_from_slice(&(script.len() as u32).to_le_bytes());
    } else {
        command.args([if mode == 0 { "--check=read-only" } else { "--inspect" }, "--json"]);
    }
    input.extend_from_slice(script.as_bytes());
    let mut child = command
        .current_dir(std::env::temp_dir())
        .env_remove("FLASH_SH_APPLET")
        .env_remove("FLASH_SH_ENCODED")
        .env_remove("FLASH_SH_EXTRA_FDS")
        .env_remove("BASH_ENV")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&input).unwrap();
    let out = child.wait_with_output().unwrap();
    let mut json = String::from_utf8(out.stdout).unwrap();
    if standby {
        assert!(json.starts_with("FSHR"), "{script:?}: {json:?}");
        json.drain(..4);
    }
    assert!(
        json.starts_with('{') && json.ends_with("}\n"),
        "{script:?}: {json:?} {:?}",
        out.stderr
    );
    (out.status.code().unwrap(), json)
}

fn check(script: &str, safe: bool) -> String {
    let mut expected = String::new();
    for mode in [0, 1] {
        let cli = report(script, mode, false);
        assert_eq!(cli.0, i32::from(!safe && mode == 0), "{script:?}: {}", cli.1);
        assert_eq!(cli, report(script, mode, true), "{script:?}, mode {mode}");
        if mode == 0 {
            let verdict = if safe { "read-only" } else { "denied" };
            assert!(
                cli.1.starts_with(&format!(
                    "{{\"mode\":\"read-only\",\"verdict\":\"{verdict}\",\"safe\":{safe},"
                )),
                "{script:?}: {}",
                cli.1
            );
            expected = cli.1.replacen("\"mode\":\"read-only\"", "\"mode\":\"inspect\"", 1);
        } else {
            assert_eq!(cli.1, expected, "{script:?}");
        }
    }
    expected
}

fn denied(scripts: &[&str]) {
    for script in scripts {
        check(script, false);
    }
}

fn allowed(scripts: &[&str]) {
    // A single denial fails the entire list. Group ordinary commands to limit process starts.
    check(&scripts.join("\n"), true);
}

#[test]
fn sed_text_escapes_addresses_and_comments() {
    for cmd in ["a", "i", "c"] {
        for action in ["e echo hi", "w out.txt"] {
            check(&format!("sed '{cmd}\\foo\\\\\n{action}' data.txt"), false);
            check(&format!(r"sed $'{cmd}\\foo\\\\\n{action}' data.txt"), false);
        }
    }
    denied(&[
        r"sed '/a/M e echo hi' data.txt",
        r"sed '/a/IM w out.txt' data.txt",
        r"sed '\%a%M e echo hi' data.txt",
        r"sed '1,/a/M w out.txt' data.txt",
        "sed '/a/i\\x\ne echo hi' data.txt",
        r"sed 's|[\]|echo hi|e' data.txt",
        r"sed '/[\]/w out.txt' data.txt",
        r"sed 's|[!]|x|w out.txt' data.txt",
        r"sed '/[!]/e echo hi' data.txt",
        "sed 's/a/b/ # comment\nw out.txt' data.txt",
        r#"sed "--" 'w out.txt' data.txt"#,
    ]);
    allowed(&[
        r#"sed "--" 's/a/b/' data.txt"#,
        "sed 's/a/b/ # write' data.txt",
        "sed 'a\\foo\\\nw out.txt' data.txt",
        "sed '/a/i\\write text' data.txt",
        "sed -n '/[[:alpha:]]/IMp' data.txt",
    ]);
}

#[test]
fn awk_fragments_continuations_and_regex_context() {
    denied(&[
        r#"awk -e 'BEGIN { print "a"' -e '> "out.txt" }'"#,
        r#"awk -e 'BEGIN { print "a",' --source '"b" > "out.txt" }'"#,
        r#"awk --source='BEGIN { printf "%s",' --source='"a" > "out.txt" }'"#,
        "awk 'BEGIN { print \"a\",\n\"b\" > \"out.txt\" }'",
        "awk 'BEGIN { printf \"%s\\n\",\n\"a\" > \"out.txt\" }'",
        "awk 'BEGIN { print 1 ?\n\"yes\" : \"no\" > \"out.txt\" }'",
        "awk 'BEGIN { print 1 ? \"yes\" : # comment\n\n\"no\" > \"out.txt\" }'",
        "awk 'BEGIN { print 1 &&\n2 > \"out.txt\" }'",
        "awk 'BEGIN { print 1 ||\n2 > \"out.txt\" }'",
        "awk 'BEGIN { print 1 +\n2 > \"out.txt\" }'",
        "awk 'BEGIN { print 3 -\n2 > \"out.txt\" }'",
        "awk 'BEGIN { print (1 >\n0) > \"out.txt\" }'",
        "awk 'BEGIN { print 1 \\\n> \"out.txt\" }'",
    ]);
    for name in ["switch", "case"] {
        let src = format!(r#"awk 'BEGIN {{ x = {name} / 2; system("echo hi"); y = x / 2 }}'"#);
        assert!(check(&src, false).contains("awk system()"));
    }
    allowed(&[
        r#"awk "--" '{print}' data.txt"#,
        "awk '{print $1}' data.txt",
        "awk 'BEGIN { switch (x) { case /foo/: print 1 } }'",
        "awk 'BEGIN { switch (x) { case /system|getline/: print 1; case /a/: print 2 } }'",
        "awk 'BEGIN { print (2 > 1)\nx = 2 > 1; print x >= 1 }'",
        "awk 'BEGIN { print i++\nx = 2 > 1 }'",
        "awk -e 'BEGIN { print 1,' -e '2 }'",
        r#"awk '{print "system > out.txt", ($1 > 1 || $2 > 2)}' data.txt"#,
    ]);
}

#[test]
fn option_values_and_wildcard_boundaries() {
    for option in [
        "-T",
        "-rT",
        "-t",
        "-k",
        "-S",
        "--temporary-directory",
        "--batch-size",
        "--buffer-size",
        "--parallel",
        "--random-source",
        "--field-separator",
        "--key",
    ] {
        check(&format!("sort {option} -- -o out.txt data.txt"), false);
    }
    denied(&[
        "sort --temporary-directory -- --output=out.txt data.txt",
        "sort -T '--' --compress-program=cat data.txt",
        "sort -T -- *",
        "sort -roout.txt data.txt",
        "jq --arg x -- -f prog.jq -n",
        "jq --arg x -- --rawfile s data.txt -n '$s'",
        "jq --argjson x -- --from-file=prog.jq -n",
        "jq --arg x -- --slurpfile s data.txt -n '$s'",
        "jq --argfile x -- -f prog.jq",
        "jq --arg x -- *",
        "awk -F -- *",
        "awk --field-separator '--' -f*",
        "git hash-object --path -- *",
        "git hash-object --path -- -w data.txt",
        "git hash-object -tw blob data.txt",
        "git -C -- hash-object --path -- -w data.txt",
        "git grep -e -- *",
        "find -- . -del*",
        "find -- . ?exec",
        "find -- . [-]delete",
        "find -- . *",
        "find -- dir1 -delete",
        "find -- . -exec echo {} \\;",
    ]);
    allowed(&[
        "sort -to data.txt",
        "sort -rto data.txt",
        "cut -do -f1 data.txt",
        "nl -so data.txt",
        "sort -T -- -- -o",
        "sort '--' -o data.txt",
        "jq --arg x -- -n '$x'",
        "jq --arg x -f --arg y -- -n '$y'",
        "git hash-object --path -- -- *",
        "find -- . -name '*.txt'",
        "cat -- *",
    ]);
}

#[test]
fn uniq_operands_and_option_values() {
    denied(&[
        r#"uniq "--" -a out.txt"#,
        r#"uniq "--" -- out.txt"#,
        "uniq -- +5 out.txt",
        "uniq -cw 5 data.txt out.txt",
        "uniq -cw5 data.txt out.txt",
        "uniq --check=5 data.txt out.txt",
        "uniq --skip-f 1 data.txt out.txt",
        "uniq -- data*",
    ]);
    allowed(&[
        "uniq -cw 5 data.txt",
        "uniq -cf 1 data.txt",
        "uniq -cs3 data.txt",
        "uniq +5 data.txt",
        "uniq --check 5 data.txt",
        "uniq --skip-f 1 data.txt",
        "uniq --skip-c 5 data.txt",
        "uniq --check-chars=5 data.txt",
        "uniq '--' -a",
    ]);
}

#[test]
fn git_grep_options_and_real_terminators() {
    for option in ["-e", "-ne", "-f", "--threads", "--parent-basename", "--max-depth", "-A"] {
        check(&format!("git grep {option} -- -Ocat"), false);
    }
    denied(&[
        r#"git grep -e -- --open-files-in-pager="cat""#,
        "git grep --open-files=cat x",
        "git grep --open-f=cat x",
        "git grep --open-fil x",
        "git grep --ext-d x",
        "git grep --textc x",
        "git grep -nOcat x",
        "git -C dir1 grep -e '--' --open-f=cat",
        "git grep --parent-base -- --open-f=cat",
    ]);
    allowed(&[
        "git grep -e -- -- -Ocat",
        "git grep -e --open-files=cat data.txt",
        "git grep -neONLY data.txt",
        "git grep -e x '--' --open-f=cat",
    ]);
}

#[test]
fn git_config_requires_a_query_with_matching_operands() {
    denied(&[
        "git config -- key val --list",
        "git config --file a.ini -- a.b --list",
        "git config -- user.x --list",
        "git config -f a.ini a.b val",
        "git config --file --list a.b val",
        "git config -f--list a.b val",
        "git config --list -- a.b",
        "git config --get --",
        "git config --get -- a.b val data.txt",
        "git config --get-urlmatch a.b",
        "git config --get a.b --list",
        "git config --list -ze",
        "git config --get a.b --file",
    ]);
    for flag in [
        "--add",
        "--replace-all",
        "--unset",
        "--unset-all",
        "--rename-section",
        "--remove-section",
        "--edit",
        "-e",
    ] {
        check(&format!("git config --list {flag}"), false);
    }
    allowed(&[
        "git config --list",
        "git config --file a.ini --list",
        "git config --get -- a.b",
        "git config --get-all a.b val",
        "git config --global --get-regexp '^a' -- val",
        "git config --get-urlmatch a.b https://example.org",
        "git config -f a.ini -l",
        "git config -fa.ini --get a.b",
        "git config --file=a.ini --show-origin --list --",
    ]);
}

#[test]
fn git_branch_and_tag_optional_arguments() {
    denied(&[
        "git branch --color branch1",
        "git branch --color -D --color branch1",
        "git branch --color --unset-upstream",
        "git branch --column -d branch1",
        "git branch --abbrev branch1",
        "git branch -avD branch1",
        "git branch --color -- branch1",
        "git tag --color tag1",
        "git tag --color -d --color tag1",
        "git tag -n 5 tag1",
        "git tag -n -d tag1",
    ]);
    for option in ["--contains", "--no-contains", "--merged", "--no-merged", "--points-at"] {
        check(&format!("git branch {option} --unset-upstream"), false);
    }
    allowed(&[
        "git branch -a -v",
        "git branch -av",
        "git branch -avv",
        "git branch -rvi",
        "git branch -al branch1",
        "git branch --color=always --column=always --sort name",
        "git branch --contains=HEAD --abbrev=5",
        "git tag -l tag1",
        "git tag -n 5",
        "git tag -n5",
        "git tag --list --format '%(refname)'",
    ]);
}

#[test]
fn git_ref_queries_and_abbreviated_writes() {
    denied(&[
        "git symbolic-ref -- HEAD refs/heads/branch1",
        "git symbolic-ref HEAD '--' refs/heads/branch1",
        "git symbolic-ref -qd HEAD",
        "git symbolic-ref -dq HEAD",
        "git symbolic-ref refs/heads/x*",
        "git symbolic-ref -- refs/heads/x*",
        "git reflog -n expire",
        "git notes --ref=foo add",
        "git notes --ref foo remove",
        "git interpret-trailers --trail -- --in-pl data.txt",
    ]);
    for prefix in ["--del", "--dele", "--delet", "--delete"] {
        check(&format!("git symbolic-ref {prefix} HEAD"), false);
    }
    for prefix in ["--in-p", "--in-pl", "--in-place"] {
        check(&format!("git interpret-trailers {prefix} data.txt"), false);
    }
    for prefix in ["--lost", "--lost-f", "--lost-found"] {
        check(&format!("git fsck {prefix}"), false);
    }
    allowed(&[
        "git symbolic-ref -- HEAD",
        "git symbolic-ref -q --short HEAD",
        "git symbolic-ref 'refs/heads/x*'",
        "git interpret-trailers --parse data.txt",
        "git fsck --no-progress",
        "git reflog -n 5",
        "git reflog --max-count 5 --skip 2",
        "git notes --ref=foo list",
        "git notes --ref foo show",
        "git notes list",
    ]);
}

#[test]
fn harmless_commands_conditionals_and_discard_redirections() {
    allowed(&[
        "if [ -f data.txt ]; then cat data.txt; fi",
        "[ -d dir1 ] && ls dir1",
        "[ 1 -eq 1 ]",
        "if test -f data.txt; then wc -l data.txt; fi",
        "if [[ -f data.txt ]]; then ls; fi",
        "cat <<'EOF'\n$(echo hi > out.txt)\nEOF",
        "cat <<< 'text'",
        "ls 2>&1",
        "ls 2>&-",
        "ls 2>/dev/null",
        "git status && git diff && git log && git show",
        "git worktree list && git stash list && git stash show",
        "git remote -v && git remote get-url origin && git submodule status",
        "git hash-object data.txt",
        "git hash-object -t blob data.txt",
        "find . -name '*.txt' | grep data | sort | uniq | wc -l",
        "sed -n '1p' data.txt && jq '.' data.txt",
        "diff data.txt out.txt && cmp data.txt out.txt",
        "readlink dir1 && realpath data.txt && du dir1 && sha256sum data.txt",
        "cat data.txt | tr a b",
    ]);
    #[cfg(windows)]
    allowed(&["ls 2>NUL", "ls 2>nUl", "ls >>'nul'", "ls >&NUL"]);
    denied(&["[a] 1 -eq 1", "ls 2>out.txt", "ls 2>NUL.txt"]);
}

fn inspect(script: &str, commands: &[&str], features: &[&str], target: Option<&str>, dynamic: bool) {
    let json = check(script, false);
    for (name, items) in [("commands", commands), ("features", features)] {
        let list = json
            .split_once(&format!("\"{name}\":["))
            .unwrap()
            .1
            .split_once(']')
            .unwrap()
            .0;
        for item in items {
            assert!(
                list.contains(&format!("\"{item}\"")),
                "{script:?} missing {name} {item}: {json}"
            );
        }
    }
    if let Some(target) = target {
        assert!(json.contains(&format!("\"target\":\"{target}\"")), "{script:?}: {json}");
    }
    assert!(
        json.contains(&format!("],\"dynamic\":{dynamic},\"syntax_error\":null")),
        "{script:?}: {json}"
    );
}

#[test]
fn inspection_descends_into_denied_compounds_and_substitutions() {
    let out = Some("out.txt");
    inspect(
        "(cat data.txt | wc -l > out.txt)",
        &["cat", "wc"],
        &["()", "|", ">"],
        out,
        false,
    );
    inspect(
        "for x in $(ls); do cat > out.txt; done",
        &["ls", "cat"],
        &["for", "$()", ">"],
        out,
        true,
    );
    inspect(
        "for ((i=0;i<1;i++)); do ls > out.txt; done",
        &["ls"],
        &["for", ">"],
        out,
        false,
    );
    inspect(
        "while test -f data.txt; do echo hi > out.txt; done",
        &["test", "echo"],
        &["while", ">"],
        out,
        false,
    );
    inspect(
        "until false; do ls > out.txt; done",
        &["false", "ls"],
        &["until", ">"],
        out,
        false,
    );
    inspect(
        "case $(pwd) in a) ls;; *) cat > out.txt;; esac",
        &["pwd", "ls", "cat"],
        &["case", "$()", ">"],
        out,
        true,
    );
    inspect(
        "f() { ls && cat > out.txt; }",
        &["ls", "cat"],
        &["funcdef", "&&", ">"],
        out,
        false,
    );
    inspect(
        "echo \"$(cat data.txt | wc -l > out.txt)\"",
        &["echo", "cat", "wc"],
        &["$()", "|", ">"],
        out,
        true,
    );
    inspect("cat <(ls > out.txt)", &["cat", "ls"], &["<()", ">"], out, true);
    inspect("echo hi > >(cat > out.txt)", &["echo", "cat"], &["<()", ">"], out, true);
    inspect(
        "f() { (echo $(cat <(ls > out.txt))); }",
        &["echo", "cat", "ls"],
        &["funcdef", "()", "$()", "<()", ">"],
        out,
        true,
    );
}

#[test]
fn assignment_words_include_declaration_indices_and_arrays() {
    for cmd in ["export", "declare", "local", "readonly"] {
        let script = format!("{cmd} x=$(cat data.txt > out.txt)");
        inspect(&script, &[cmd, "cat"], &["assign", "$()", ">"], Some("out.txt"), true);
    }
    inspect("local x=$VAR", &["local"], &["assign", "$"], None, true);
    inspect("readonly x=$((1+1))", &["readonly"], &["assign", "$(())"], None, true);
    inspect(
        "readonly x=$(($(printf 1)+1))",
        &["readonly", "printf"],
        &["assign", "$(())", "$()"],
        None,
        true,
    );
    inspect("(( x = $(printf 1) ))", &["printf"], &["(())", "$()"], None, true);
    inspect(
        "declare -a x=($(cat data.txt) $VAR)",
        &["declare", "cat"],
        &["assign", "$()", "$"],
        None,
        true,
    );
    inspect(
        "declare x[$(printf 1)]=$VAR",
        &["declare", "printf"],
        &["assign", "$()", "$"],
        None,
        true,
    );
    inspect("x=$(ls) cat data.txt", &["ls", "cat"], &["assign", "$()"], None, true);
    inspect("export x=abc", &["export"], &["assign"], None, false);
}
