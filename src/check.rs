//! Static, fail-closed AST checker for `flash-sh --check=read-only` and `--inspect`.
//!
//! IMPORTANT SECURITY BOUNDARY:
//! This module performs purely static analysis on `flash-sh`'s parsed AST without executing
//! any command, expanding any variable, or reading target files. It is an advisory classifier
//! intended for upper-layer callers (e.g. approval/guard layers) to eliminate parser drift on
//! common static read-only commands. It is **not** an OS sandbox and does not enforce
//! workspace-write isolation at runtime.

use crate::ast::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CheckMode {
    ReadOnly,
    Inspect,
}

#[derive(Debug, Clone)]
pub struct RedirSummary {
    pub op: &'static str,
    pub target: String,
    pub dynamic: bool,
}

#[derive(Debug, Clone)]
pub struct CheckReport {
    pub mode: &'static str,
    pub verdict: &'static str,
    pub safe: bool,
    pub reasons: Vec<String>,
    pub commands: Vec<String>,
    pub features: Vec<String>,
    pub redirs: Vec<RedirSummary>,
    pub dynamic: bool,
    pub syntax_error: Option<String>,
}

impl CheckReport {
    pub fn to_json(&self) -> String {
        let mut s = String::with_capacity(256);
        s.push('{');
        s.push_str("\"mode\":");
        push_json_str(&mut s, self.mode);
        s.push_str(",\"verdict\":");
        push_json_str(&mut s, self.verdict);
        s.push_str(",\"safe\":");
        s.push_str(if self.safe { "true" } else { "false" });
        s.push_str(",\"reasons\":[");
        for (i, r) in self.reasons.iter().enumerate() {
            if i > 0 { s.push(','); }
            push_json_str(&mut s, r);
        }
        s.push_str("],\"commands\":[");
        for (i, c) in self.commands.iter().enumerate() {
            if i > 0 { s.push(','); }
            push_json_str(&mut s, c);
        }
        s.push_str("],\"features\":[");
        for (i, f) in self.features.iter().enumerate() {
            if i > 0 { s.push(','); }
            push_json_str(&mut s, f);
        }
        s.push_str("],\"redirs\":[");
        for (i, r) in self.redirs.iter().enumerate() {
            if i > 0 { s.push(','); }
            s.push_str("{\"op\":");
            push_json_str(&mut s, r.op);
            s.push_str(",\"target\":");
            push_json_str(&mut s, &r.target);
            s.push_str(",\"dynamic\":");
            s.push_str(if r.dynamic { "true" } else { "false" });
            s.push('}');
        }
        s.push_str("],\"dynamic\":");
        s.push_str(if self.dynamic { "true" } else { "false" });
        s.push_str(",\"syntax_error\":");
        match &self.syntax_error {
            Some(e) => push_json_str(&mut s, e),
            None => s.push_str("null"),
        }
        s.push('}');
        s
    }
}

fn push_json_str(out: &mut String, s: &str) {
    use crate::shell::RAW_BYTE_ESC;
    out.push('"');
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            // JSON is written directly to stdout. Drop exactly one shell
            // escape from a literal scalar, including the doubled escape.
            RAW_BYTE_ESC => out.push(chars.next_if(|&c| c >= RAW_BYTE_ESC).unwrap_or(ch)),
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

pub fn analyze(src: &str, mode: CheckMode) -> (CheckReport, i32) {
    let mode_name = match mode {
        CheckMode::ReadOnly => "read-only",
        CheckMode::Inspect => "inspect",
    };
    let prog = match crate::parser::parse_script(src) {
        Ok(p) => p,
        Err(e) => {
            let msg = format!("line {}: {}", e.line, e.msg);
            let rep = CheckReport {
                mode: mode_name,
                verdict: "syntax-error",
                safe: false,
                reasons: vec![msg.clone()],
                commands: vec![],
                features: vec![],
                redirs: vec![],
                dynamic: false,
                syntax_error: Some(msg),
            };
            return (rep, 2);
        }
    };

    let mut st = Checker::default();
    st.visit_program(&prog);
    if st.commands.is_empty() && st.reasons.is_empty() {
        st.deny("no command recognised");
    }
    let safe = st.reasons.is_empty();
    let verdict = if safe { "read-only" } else { "denied" };
    let code = match mode {
        CheckMode::ReadOnly => if safe { 0 } else { 1 },
        CheckMode::Inspect => 0,
    };
    let rep = CheckReport {
        mode: mode_name,
        verdict,
        safe,
        reasons: st.reasons,
        commands: st.commands,
        features: st.features,
        redirs: st.redirs,
        dynamic: st.dynamic,
        syntax_error: None,
    };
    (rep, code)
}

#[derive(Default)]
struct Checker {
    reasons: Vec<String>,
    commands: Vec<String>,
    features: Vec<String>,
    redirs: Vec<RedirSummary>,
    dynamic: bool,
}

#[derive(Default)]
struct WordInfo {
    text: String,
    dynamic: bool,
    has_unquoted_glob: bool,
    has_unquoted_brace: bool,
}

// Keep this in sync with the one-argument predicates in find::Parser::prim.
// An operand can itself spell a predicate, so only consume it once.
fn find_takes_value(t: &str) -> bool {
    matches!(t,
        "-name" | "-iname" | "-lname" | "-ilname" | "-path" | "-ipath" | "-wholename" | "-iwholename"
        | "-regex" | "-iregex" | "-regextype" | "-printf" | "-type" | "-xtype" | "-samefile"
        | "-inum" | "-links" | "-size" | "-perm" | "-maxdepth" | "-mindepth"
        | "-mtime" | "-atime" | "-ctime" | "-mmin" | "-amin" | "-cmin" | "-newer" | "-anewer" | "-cnewer"
        | "-uid" | "-gid" | "-user" | "-group" | "-fstype"
    ) || matches!(t.strip_prefix("-newer").map(str::as_bytes),
        Some([b'a' | b'm' | b'c' | b'B', b'a' | b'm' | b'c' | b'B' | b't']))
}

impl Checker {
    fn deny(&mut self, msg: impl Into<String>) {
        let m = msg.into();
        if !self.reasons.contains(&m) {
            self.reasons.push(m);
        }
    }

    fn add_feature(&mut self, f: &str) {
        if !self.features.iter().any(|x| x == f) {
            self.features.push(f.to_string());
        }
    }

    fn add_command(&mut self, c: &str) {
        if !self.commands.iter().any(|x| x == c) {
            self.commands.push(c.to_string());
        }
    }

    fn inspect_word(&mut self, w: &Word) -> WordInfo {
        let mut info = WordInfo::default();
        for p in &w.parts {
            self.inspect_part(p, false, &mut info);
        }
        info
    }

    fn inspect_part(&mut self, p: &WordPart, in_dq: bool, info: &mut WordInfo) {
        match p {
            WordPart::Lit(s) => {
                if !in_dq {
                    if has_glob_meta(s) {
                        info.has_unquoted_glob = true;
                    }
                    if has_brace_exp_meta(s) {
                        info.has_unquoted_brace = true;
                    }
                }
                info.text.push_str(s);
            }
            WordPart::SQ(s) | WordPart::ExtQuote(_, s) => info.text.push_str(s),
            WordPart::DQ(parts) => {
                for sub in parts {
                    self.inspect_part(sub, true, info);
                }
            }
            WordPart::Param(param) => {
                info.dynamic = true;
                self.dynamic = true;
                self.add_feature("$");
                self.deny("parameter expansion is fail-closed in read-only mode");
                if let Subscript::Index(w) = &param.sub {
                    self.inspect_word(w);
                }
                self.inspect_param_op(&param.op);
            }
            WordPart::CmdSub(body) => {
                info.dynamic = true;
                self.dynamic = true;
                self.add_feature("$()");
                self.deny("command substitution is fail-closed in read-only mode");
                self.visit_program(body);
            }
            WordPart::ProcSub(body, _) => {
                info.dynamic = true;
                self.dynamic = true;
                self.add_feature("<()");
                self.deny("process substitution is fail-closed in read-only mode");
                self.visit_program(body);
            }
            WordPart::Arith(expr) => {
                info.dynamic = true;
                self.dynamic = true;
                self.add_feature("$(())");
                self.deny("arithmetic expansion is fail-closed in read-only mode");
                self.inspect_word(expr);
            }
            WordPart::Tilde(_) => {
                info.dynamic = true;
                self.dynamic = true;
                self.add_feature("~");
                self.deny("tilde expansion is fail-closed in read-only mode");
            }
        }
    }

    fn inspect_param_op(&mut self, op: &ParamOp) {
        use ParamOp::*;
        match op {
            Default(_, w) | Assign(_, w) | Error(_, w) | Alt(_, w) | RemPrefix(_, w)
            | RemSuffix(_, w) | Case(_, _, Some(w)) | Substr(w, None) => {
                self.inspect_word(w);
            }
            Replace(_, a, b) | Substr(a, Some(b)) => {
                self.inspect_word(a);
                self.inspect_word(b);
            }
            IndirectOp(inner) => self.inspect_param_op(inner),
            Plain | Length | Indirect | Keys | Transform(_) | PrefixNames(_) | BadSubst(_)
            | Case(_, _, None) => {}
        }
    }

    fn visit_program(&mut self, prog: &Program) {
        for item in &prog.items {
            if item.background {
                self.add_feature("&");
                self.deny("background job '&' is not allowed in read-only mode");
            }
            self.visit_andor(&item.cmd);
        }
    }

    fn visit_andor(&mut self, ao: &AndOr) {
        self.visit_pipeline(&ao.first);
        for (op, pl) in &ao.rest {
            self.add_feature(match op {
                AndOrOp::And => "&&",
                AndOrOp::Or => "||",
            });
            self.visit_pipeline(pl);
        }
    }

    fn visit_pipeline(&mut self, pl: &Pipeline) {
        if pl.cmds.len() > 1 {
            self.add_feature("|");
        }
        for cmd in &pl.cmds {
            self.visit_command(cmd);
        }
    }

    fn visit_command(&mut self, cmd: &Command) {
        match cmd {
            Command::Simple(sc) => self.visit_simple(sc),
            Command::FuncDef(_, body, _) => {
                self.add_feature("funcdef");
                self.deny("function definition is not allowed in read-only mode");
                self.visit_command(body);
            }
            Command::Compound(c, redirs) => {
                self.check_redirs(redirs);
                match c {
                    Compound::Brace(p) => self.visit_program(p),
                    Compound::If(arms, els) => {
                        for (cond, body) in arms {
                            self.visit_program(cond);
                            self.visit_program(body);
                        }
                        if let Some(e) = els {
                            self.visit_program(e);
                        }
                    }
                    Compound::Cond(expr, _) => {
                        self.add_command("[[");
                        self.visit_cond(expr);
                    }
                    Compound::Subshell(body) => {
                        self.add_feature("()");
                        self.deny("subshell '( ... )' is fail-closed in read-only mode");
                        self.visit_program(body);
                    }
                    Compound::For(_, words, body) => {
                        self.add_feature("for");
                        self.deny("for loop is fail-closed in read-only mode");
                        for w in words.iter().flatten() {
                            self.inspect_word(w);
                        }
                        self.visit_program(body);
                    }
                    Compound::ArithFor(init, test, step, body, _) => {
                        self.add_feature("for");
                        self.deny("for loop is fail-closed in read-only mode");
                        for w in [init, test, step] {
                            self.inspect_word(w);
                        }
                        self.visit_program(body);
                    }
                    Compound::While(cond, body, until) => {
                        self.add_feature(if *until { "until" } else { "while" });
                        self.deny("while/until loop is fail-closed in read-only mode");
                        self.visit_program(cond);
                        self.visit_program(body);
                    }
                    Compound::Case(word, arms) => {
                        self.add_feature("case");
                        self.deny("case statement is fail-closed in read-only mode");
                        self.inspect_word(word);
                        for (patterns, body, _) in arms {
                            for pattern in patterns {
                                self.inspect_word(pattern);
                            }
                            self.visit_program(body);
                        }
                    }
                    Compound::Arith(expr, _) => {
                        self.add_feature("(())");
                        self.deny("arithmetic command '(( ... ))' is not allowed in read-only mode");
                        self.inspect_word(expr);
                    }
                }
            }
        }
    }

    fn visit_cond(&mut self, expr: &CondExpr) {
        match expr {
            CondExpr::And(a, b) | CondExpr::Or(a, b) => {
                self.visit_cond(a);
                self.visit_cond(b);
            }
            CondExpr::Not(a) => self.visit_cond(a),
            CondExpr::Word(w) => { self.inspect_word(w); }
            CondExpr::Unary(op, w) => {
                let arg = self.inspect_word(w);
                self.check_var_test(op, &arg.text);
            }
            CondExpr::Binary(op, a, b) => {
                for w in [a, b] {
                    let arg = self.inspect_word(w);
                    let t = arg.text.as_str();
                    if matches!(op.as_str(), "-eq" | "-ne" | "-lt" | "-le" | "-gt" | "-ge")
                        && !crate::parser::is_name(t) && !is_digits(t.strip_prefix(['+', '-']).unwrap_or(t))
                    {
                        self.deny("arithmetic comparison requires plain integers or identifiers in read-only mode");
                    }
                }
            }
        }
    }

    fn check_var_test(&mut self, op: &str, name: &str) {
        if matches!(op, "-v" | "-R")
            && (name.contains(['[', '=']) || name.contains("++") || name.contains("--"))
        {
            self.deny("variable test with subscript or assignment may modify shell variables");
        }
    }

    fn check_redirs(&mut self, redirs: &[Redir]) {
        for r in redirs {
            let op_s = redir_op_str(&r.op);
            if r.fd_var.is_some() {
                self.dynamic = true;
                self.add_feature(">");
                self.deny("dynamic file descriptor variable redirection is not allowed in read-only mode");
            }
            let tinfo = self.inspect_word(&r.target);
            let target_disp = if tinfo.dynamic {
                "<dynamic>".to_string()
            } else {
                tinfo.text.clone()
            };
            self.redirs.push(RedirSummary {
                op: op_s,
                target: target_disp.clone(),
                dynamic: tinfo.dynamic,
            });
            if tinfo.dynamic {
                self.deny(format!("redirection '{}' uses dynamic target", op_s));
                continue;
            }
            if tinfo.has_unquoted_glob || tinfo.has_unquoted_brace {
                self.deny(format!("redirection '{}' uses glob or brace expansion", op_s));
                continue;
            }
            match r.op {
                RedirOp::In | RedirOp::HereString => {}
                RedirOp::HereDoc => {
                    if let Some(body) = r.heredoc.as_ref().and_then(|c| c.get()) {
                        let _ = self.inspect_word(body);
                    }
                }
                RedirOp::DupIn => {
                    if !is_fd_dup_target(&tinfo.text) {
                        self.deny(format!("redirection '{}' has non-descriptor target '{}'", op_s, tinfo.text));
                    }
                }
                RedirOp::DupOut => {
                    if is_fd_dup_target(&tinfo.text) || (r.fd.is_none() && is_safe_output(&tinfo.text)) {
                        // Safe fd routing (2>&1, >&2, 2>&-) or discard.
                    } else {
                        self.add_feature(">");
                        self.deny(format!("output redirection '{}' writes to '{}'", op_s, tinfo.text));
                    }
                }
                RedirOp::Out | RedirOp::Append | RedirOp::Clobber | RedirOp::AndOut | RedirOp::AndAppend => {
                    if !is_safe_output(&tinfo.text) {
                        self.add_feature(">");
                        self.deny(format!("output redirection '{}' writes to '{}'", op_s, tinfo.text));
                    }
                }
                RedirOp::InOut => {
                    self.add_feature(">");
                    self.deny(format!("read-write redirection '<>' opens '{}' for writing", tinfo.text));
                }
            }
        }
    }

    fn visit_simple(&mut self, sc: &SimpleCmd) {
        // Keep the outer command first, even when its assignments or arguments
        // contain commands of their own. A dynamic head still has words to visit.
        let head = sc.words.first().and_then(|w| {
            let name = self.inspect_word(w);
            if name.dynamic || (name.has_unquoted_glob && name.text != "[")
                || name.has_unquoted_brace || name.text.is_empty()
            {
                self.deny("command name is dynamic or uses expansion");
                return None;
            }
            self.add_command(&name.text);
            Some(name.text)
        });
        if !sc.assigns.is_empty() || !sc.decl_assigns.is_empty() {
            self.add_feature("assign");
            self.deny("variable assignment is not allowed in read-only mode");
            for a in sc.assigns.iter().chain(sc.decl_assigns.iter().map(|(_, a)| a)) {
                if let Some(idx) = &a.index {
                    let _ = self.inspect_word(idx);
                }
                match &a.value {
                    AssignValue::Scalar(w) => { let _ = self.inspect_word(w); }
                    AssignValue::Array(ws) => {
                        for w in ws {
                            let _ = self.inspect_word(w);
                        }
                    }
                }
            }
        }
        self.check_redirs(&sc.redirs);
        if sc.words.is_empty() {
            if sc.assigns.is_empty() {
                self.deny("empty command");
            }
            return;
        }
        let mut args = Vec::with_capacity(sc.words.len() - 1);
        for w in &sc.words[1..] {
            let a = self.inspect_word(w);
            if a.has_unquoted_brace {
                self.deny(format!("brace expansion in argument '{}' is fail-closed in read-only mode", a.text));
            }
            args.push(a);
        }

        let Some(head) = head else { return };
        if head != ":" && head.contains(['/', '\\', ':']) {
            self.deny(format!("path-qualified command '{}' is not allowed in read-only mode", head));
            return;
        }
        self.check_command_policy(&head, &args);
    }

    fn check_glob(&mut self, a: &WordInfo) {
        if a.has_unquoted_glob && starts_with_glob_or_dash(&a.text) {
            self.deny(format!("unquoted glob '{}' may expand to an option flag", a.text));
        }
    }

    fn check_command_policy(&mut self, head: &str, args: &[WordInfo]) {
        match head {
            // Pure read-only shell builtins
            "true" | "false" | ":" | "pwd" | "echo" => {}
            "test" | "[" => {
                for pair in args.windows(2) {
                    self.check_var_test(&pair[0].text, &pair[1].text);
                }
            }
            "printf" => {
                for a in args {
                    if a.text == "--" {
                        break;
                    }
                    if a.text.starts_with("-v") {
                        self.deny("printf -v assigns a shell variable");
                        break;
                    }
                    if !a.text.starts_with('-') || a.text == "-" {
                        break;
                    }
                }
            }
            // Pure inspection applets with no file-writing flags
            "cat" | "head" | "tail" | "wc" | "ls" | "stat" | "paste" | "comm" | "join" | "tac"
            | "rev" | "seq" | "basename" | "dirname" | "realpath" | "readlink" | "md5sum"
            | "sha256sum" | "du" | "nproc" | "uname" | "whoami" | "id" | "cmp" | "diff"
            | "od" | "grep" | "egrep" | "fgrep" | "printenv" | "expand" | "expr"
            | "cygpath" | "type" | "shuf" => {}
            "command" if command_query(args) => {}
            "env" if env_query(args) => {}
            // xargs remains outside the allowlist for every spelling, including
            // --max-lines (whose optional count is accepted only with '=').
            "base64" | "tr" | "fold" | "nl" | "cut" | "sort" | "date" | "jq" => {}
            "uniq" => return self.check_uniq(args),
            "find" => {
                let mut needs_value = false;
                for a in args {
                    let t = a.text.as_str();
                    let literal = !a.dynamic && !a.has_unquoted_glob && !a.has_unquoted_brace;
                    if needs_value && literal {
                        needs_value = false;
                        continue;
                    }
                    needs_value = literal && find_takes_value(t);
                    if matches!(t, "-L" | "-H" | "-follow") {
                        self.deny(format!("find option '{}' may follow links outside the workspace", t));
                    } else if t == "-delete"
                        || t.starts_with("-exec")
                        || t.starts_with("-ok")
                        || t.starts_with("-fprint")
                        || t.starts_with("-fls")
                    {
                        self.deny(format!("find action '{}' may modify files or execute commands", t));
                    }
                }
            }
            "sed" => self.check_sed(args),
            "awk" | "gawk" => self.check_awk(args),
            "git" => return self.check_git(args),
            other => {
                self.deny(format!("command '{}' is not in the read-only allowlist", other));
                return;
            }
        }

        // Scan flags and guard globs using the same option boundary. A value can
        // itself be "--", or expand into more than one argument before dispatch.
        let takes_value = match head {
            "sort" => "kStTo",
            "diff" => "DUCLIFWxXS",
            "shuf" => "nio",
            "cut" => "bcdf",
            "nl" => "bdfhilnsvw",
            "base64" | "fold" => "w",
            "awk" | "gawk" => "Fvef",
            "sed" => "efl",
            "jq" => "fL",
            "date" => "dfrsI",
            "grep" | "egrep" | "fgrep" => "ABCDdefm",
            "ls" => "ITw",
            "du" => "BdX",
            _ => "",
        };
        let mut values = 0;
        for (index, a) in args.iter().enumerate() {
            // Even *.txt can match -o.txt. Limit this exception to inspection
            // applets without options that write files or execute commands.
            let extension = matches!(head, "ls" | "cat" | "wc" | "grep" | "egrep" | "fgrep" | "head")
                && a.text.strip_prefix("*.").is_some_and(|ext| {
                    !ext.is_empty() && ext.bytes().all(|b| b.is_ascii_alphanumeric())
                });
            if !extension {
                self.check_glob(a);
            }
            if values > 0 {
                values -= 1;
                continue;
            }
            let t = a.text.as_str();
            if t == "--" && head != "find" {
                break;
            }
            let (flags, needs_arg) = short_flags(t, takes_value);
            // date -I[FMT] only accepts an attached value. A following -s is still an option.
            let needs_arg = needs_arg && !(head == "date" && flags.ends_with('I'));
            let option = match head {
                "diff" if !t.contains('=') => crate::fast::option_name(t, DIFF_OPTIONS),
                "sort" if !t.contains('=') => crate::fast::option_name(t, SORT_OPTIONS),
                "sed" if !t.contains('=') => crate::fast::option_name(t, crate::applets::sed::LONG_OPTIONS),
                "awk" | "gawk" if !t.contains('=') => crate::fast::option_name(t, crate::applets::awk::LONG_OPTIONS),
                _ => t,
            };
            values = match (head, option) {
                ("grep" | "egrep" | "fgrep", "--regexp" | "--file" | "--after-context"
                    | "--before-context" | "--context" | "--directories" | "--devices" | "--max-count"
                    | "--exclude" | "--include" | "--exclude-dir" | "--exclude-from" | "--label" | "--group-separator")
                | ("ls", "--ignore" | "--hide" | "--width" | "--tabsize" | "--block-size" | "--format" | "--sort" | "--time" | "--time-style")
                | ("du", "--block-size" | "--max-depth" | "--exclude-from" | "--exclude" | "--threshold") => 1,
                ("shuf", opt) if ["--head-count", "--input-range", "--random-source"]
                    .iter().any(|name| long_option_prefix(opt, name)) => 1,
                ("diff", "--from-file" | "--to-file" | "--tabsize" | "--horizon-lines" | "--ifdef"
                    | "--palette" | "--old-group-format" | "--new-group-format" | "--unchanged-group-format"
                    | "--line-format" | "--new-line-format" | "--old-line-format" | "--unchanged-line-format"
                    | "--changed-group-format" | "--label" | "--ignore-matching-lines" | "--show-function-line"
                    | "--width" | "--exclude-from" | "--exclude" | "--starting-file")
                | ("sort", "--temporary-directory" | "--field-separator" | "--key" | "--batch-size"
                    | "--buffer-size" | "--parallel" | "--random-source" | "--files0-from" | "--sort")
                | ("awk" | "gawk", "--source" | "--field-separator" | "--assign")
                | ("sed", "--expression" | "--line-length")
                | ("nl", "--body-numbering" | "--footer-numbering" | "--header-numbering"
                    | "--line-increment" | "--join-blank-lines" | "--number-format" | "--number-width"
                    | "--starting-line-number" | "--section-delimiter" | "--number-separator")
                | ("fold", "--width")
                | ("base64", "--wrap")
                | ("cut", "--bytes" | "--characters" | "--delimiter" | "--fields" | "--output-delimiter")
                | ("date", "--date" | "--file" | "--reference")
                | ("jq", "--indent") => 1,
                ("jq", "--arg" | "--argjson" | "--slurpfile" | "--rawfile" | "--argfile") => 2,
                _ => usize::from(needs_arg),
            };
            let name = if head == "sort" {
                crate::fast::option_name(t, SORT_OPTIONS)
            } else {
                long_name(t)
            };
            match head {
                "wc" | "du" if long_option_prefix(name, "--files0-from") => {
                    self.deny(format!("{} may read paths from an indirect file list", head));
                }
                "md5sum" | "sha256sum" if flags.contains('c') || long_option_prefix(name, "--check") => {
                    self.deny(format!("{} may read paths from a checksum file", head));
                }
                "grep" | "egrep" | "fgrep" if flags.contains('R') || long_option_prefix(name, "--dereference-recursive") => {
                    self.deny("recursive grep may follow links outside the workspace");
                }
                "ls" | "du" if flags.contains('L') || long_option_prefix(name, "--dereference") => {
                    self.deny(format!("{} may follow links outside the workspace", head));
                }
                "shuf" if flags.contains('o') || long_option_prefix(name, "--output") => {
                    self.deny("shuf -o/--output writes to a file");
                }
                "diff" if flags.contains('r') || option == "--recursive" => {
                    self.deny("recursive diff may follow links outside the workspace");
                }
                // Treat --fi conservatively even where field-separator also matches.
                "sort" if flags.contains('o')
                    || matches!(name, "--output" | "--compress-program" | "--files0-from" | "--fi") => {
                    self.deny(format!("sort option '{}' is not allowed in read-only mode", t));
                }
                "sort" if flags.contains('T') || name == "--temporary-directory" => {
                    // Preserve the existing -T -- operand boundary. The following --
                    // (if present) still terminates option processing.
                    if needs_arg && args.get(index + 1).is_some_and(|v| v.text == "--") {
                        continue;
                    }
                    self.deny("sort temporary directory may receive writes");
                }
                "base64" | "tr" | "fold" | "nl" | "cut" if flags.contains('o') || name == "--output"
                    || (head == "base64" && long_option_prefix(name, "--output")) => {
                    self.deny(format!("{} output flag (-o/--output) is not allowed in read-only mode", head));
                }
                "jq" if flags.contains(['f', 'L']) || matches!(name,
                    "--from-file" | "--rawfile" | "--slurpfile" | "--argfile" | "--library-path") => {
                    self.deny(format!("jq option '{}' loads external script/library files", t));
                }
                "date" if flags.contains('s') || name == "--set" => {
                    self.deny("date -s/--set modifies system time");
                }
                _ => continue,
            }
            break;
        }
    }

    fn check_uniq(&mut self, args: &[WordInfo]) {
        let mut pos = 0;
        let mut after_dd = false;
        let mut skip_next = false;
        for a in args {
            if a.has_unquoted_glob {
                self.deny("uniq with unquoted glob may expand to an output file operand");
                return;
            }
            if skip_next {
                skip_next = false;
                continue;
            }
            let t = a.text.as_str();
            if !after_dd {
                if t == "--" {
                    after_dd = true;
                    continue;
                }
                if t.starts_with('-') && t != "-" {
                    // --c also matches --count, and --skip- needs a field/char suffix.
                    skip_next = short_flags(t, "fsw").1
                        || (t.starts_with("--ch") && "--check-chars".starts_with(t))
                        || (t.starts_with("--skip-f") && "--skip-fields".starts_with(t))
                        || (t.starts_with("--skip-c") && "--skip-chars".starts_with(t));
                    continue;
                }
                if t.strip_prefix('+').is_some_and(is_digits) {
                    continue;
                }
            }
            pos += 1;
            if pos >= 2 {
                self.deny("uniq with two file arguments writes to the second file");
                return;
            }
        }
    }

    fn check_sed(&mut self, args: &[WordInfo]) {
        let mut scripts = Vec::new();
        let mut first_operand = None;
        let mut version = false;
        let mut it = args.iter().map(|a| a.text.as_str());
        while let Some(t) = it.next() {
            if t == "--" {
                first_operand = first_operand.or_else(|| it.next());
                break;
            }
            if !t.starts_with('-') || t == "-" {
                first_operand.get_or_insert(t);
                continue;
            }
            let name = crate::fast::option_name(t, crate::applets::sed::LONG_OPTIONS);
            let (flags, needs_arg) = short_flags(t, "efil");
            if flags.contains('i') || name == "--in-place" {
                self.deny("sed -i/--in-place modifies files in place");
                return;
            }
            if flags.contains('f') || name == "--file" {
                self.deny("sed -f/--file cannot be statically audited");
                return;
            }
            if !t.contains('=') && matches!(name, "--version" | "--help") {
                version = true;
                continue;
            }
            if !t.contains('=') && matches!(name, "--quiet" | "--silent" | "--regexp-extended" | "--null-data"
                | "--unbuffered" | "--separate" | "--posix" | "--follow-symlinks" | "--sandbox")
            {
                continue;
            }
            let (expression, value) = if matches!(name, "--expression" | "--line-length") {
                (name == "--expression", t.split_once('=').map(|(_, v)| v).or_else(|| it.next()))
            } else if !flags.is_empty() && flags.bytes().all(|b| b"nErzusel".contains(&b)) {
                if !flags.ends_with(['e', 'l']) {
                    continue;
                }
                (flags.ends_with('e'), if needs_arg { it.next() } else { Some(&t[1 + flags.len()..]) })
            } else {
                self.deny(format!("sed option '{}' is fail-closed in read-only mode", t));
                return;
            };
            let Some(value) = value else {
                self.deny(format!("sed option '{}' missing argument", t));
                return;
            };
            if expression {
                scripts.push(value);
            } else if !is_digits(value) {
                self.deny("sed line length must be a non-negative integer");
                return;
            }
        }
        // Like the applet, only use the first operand if no explicit script was supplied.
        if scripts.is_empty() {
            scripts.extend(first_operand);
        }
        if scripts.is_empty() && !version {
            self.deny("sed missing script argument");
        } else if sed_script_is_dangerous(&scripts.join("\n")) {
            self.deny("sed script contains write/exec/read command (e/w/W/r/R) or unparseable syntax");
        }
    }

    fn check_awk(&mut self, args: &[WordInfo]) {
        if let [a] = args {
            let arg = crate::fast::expand_option(&a.text, crate::applets::awk::LONG_OPTIONS);
            if matches!(arg.as_ref(), "--version" | "--help" | "-V" | "-h") { return; }
        }
        let mut scripts: Vec<&str> = Vec::new();
        let mut saw_e = false;
        let mut i = 0;
        let mut after_dd = false;
        while i < args.len() {
            let a = &args[i];
            let t = a.text.as_str();
            if !after_dd && t == "--" {
                after_dd = true;
                i += 1;
                continue;
            }
            if !after_dd && t.starts_with('-') && t != "-" {
                if t.starts_with("--") {
                    let name = crate::fast::option_name(t, crate::applets::awk::LONG_OPTIONS);
                    let value = t.split_once('=').map(|(_, v)| v);
                    if matches!(name, "--file" | "--exec" | "--include" | "--load" | "--profile"
                        | "--pretty-print" | "--dump-variables" | "--source-file" | "--compat")
                    {
                        self.deny(format!("awk option '{}' is not allowed in read-only mode", t));
                        return;
                    }
                    if matches!(name, "--source" | "--field-separator" | "--assign") {
                        let Some(value) = value.or_else(|| {
                            i += 1;
                            args.get(i).map(|a| a.text.as_str())
                        }) else {
                            self.deny(format!("awk option '{}' missing argument", t));
                            return;
                        };
                        if name == "--source" {
                            saw_e = true;
                            scripts.push(value);
                        }
                        i += 1;
                        continue;
                    }
                    if value.is_none() && matches!(name, "--posix" | "--traditional" | "--characters-as-bytes"
                        | "--re-interval" | "--csv" | "--sandbox" | "--non-decimal-data" | "--use-lc-numeric"
                        | "--lint" | "--lint-old" | "--optimize" | "--no-optimize")
                    {
                        i += 1;
                        continue;
                    }
                    self.deny(format!("unrecognized awk option '{}' is fail-closed in read-only mode", t));
                    return;
                }
                let bytes = t.as_bytes();
                let mut k = 1;
                while k < bytes.len() {
                    match bytes[k] {
                        b'F' | b'v' => {
                            if k + 1 >= bytes.len() {
                                i += 1;
                            }
                            break;
                        }
                        b'e' => {
                            saw_e = true;
                            let after = &t[k + 1..];
                            if !after.is_empty() {
                                scripts.push(after);
                            } else {
                                i += 1;
                                match args.get(i) {
                                    Some(s) => scripts.push(&s.text),
                                    None => {
                                        self.deny("awk -e missing program argument");
                                        return;
                                    }
                                }
                            }
                            break;
                        }
                        b'b' | b'c' | b'r' | b'P' | b'S' | b't' | b'k' | b'n' | b'N' => {}
                        c => {
                            self.deny(format!("awk option '-{}' is not allowed in read-only mode", c as char));
                            return;
                        }
                    }
                    k += 1;
                }
                i += 1;
                continue;
            }
            if !saw_e && scripts.is_empty() {
                scripts.push(t);
            }
            i += 1;
        }
        if scripts.is_empty() {
            self.deny("awk missing program argument");
            return;
        }
        if let Some(why) = awk_script_danger(&scripts.join("\n")) {
            self.deny(why);
        }
    }

    fn check_git(&mut self, args: &[WordInfo]) {
        // Parse global git flags up to subcommand.
        let mut i = 0;
        while i < args.len() {
            let t = args[i].text.as_str();
            if !t.starts_with('-') {
                break;
            }
            if t == "-c"
                || t.starts_with("-c")
                || t == "--config-env"
                || t.starts_with("--config-env=")
                || t == "--exec-path"
                || t.starts_with("--exec-path=")
                || t == "--upload-pack"
                || t.starts_with("--upload-pack=")
                || t == "--receive-pack"
                || t.starts_with("--receive-pack=")
            {
                self.deny(format!("git global option '{}' can inject executable config/helpers", t));
                return;
            }
            if t == "--super-prefix" {
                i += 2;
                continue;
            }
            if matches!(
                t,
                "--no-pager" | "--no-advice" | "-P" | "--literal-pathspecs"
                    | "--glob-pathspecs" | "--noglob-pathspecs" | "--icase-pathspecs"
                    | "--no-optional-locks" | "--no-replace-objects"
                    | "--version" | "-v" | "--help" | "-h"
            ) {
                i += 1;
                continue;
            }
            self.deny(format!("git global option '{}' is fail-closed in read-only mode", t));
            return;
        }
        for a in args.iter().take(i + 1) {
            self.check_glob(a);
        }
        let Some(sub) = args.get(i).map(|w| w.text.as_str()) else {
            // `git --version` / bare `git`
            return;
        };
        let sub_args = &args[i + 1..];
        let short_values = match sub {
            "grep" => "efABCm",
            "hash-object" => "t",
            "config" => "f",
            "reflog" => "n",
            _ => "",
        };
        let mut skip_value = false;
        let mut consumed_separator = false;
        for (index, a) in sub_args.iter().enumerate() {
            self.check_glob(a);
            if skip_value {
                consumed_separator |= a.text == "--";
                skip_value = false;
                continue;
            }
            let t = a.text.as_str();
            if t == "--" {
                break;
            }
            let (flags, needs_arg) = short_flags(t, short_values);
            skip_value = needs_arg || match sub {
                "grep" => ["--threads", "--parent-basename", "--max-depth", "--max-count",
                    "--before-context", "--after-context", "--context", "--regexp", "--file"]
                    .iter().any(|opt| long_option_prefix(t, opt)),
                "hash-object" => long_option_prefix(t, "--path"),
                "cat-file" => long_option_prefix(t, "--path") || t == "--filter",
                "config" => matches!(t, "--file" | "--blob" | "--type" | "--default"),
                "branch" | "tag" => matches!(t, "--sort" | "--format"),
                "reflog" => matches!(t, "--max-count" | "--skip"),
                "notes" => t == "--ref",
                "interpret-trailers" => ["--trailer", "--where", "--if-exists", "--if-missing"]
                    .iter().any(|opt| long_option_prefix(t, opt)),
                _ => false,
            };
            // A revision option can consume "--". Keep inspecting other flag-like
            // values because some options take an optional argument only with '='.
            if sub_args.get(index + 1).is_some_and(|v| v.text == "--")
                && matches!(sub, "log" | "show" | "reflog" | "whatchanged" | "rev-list" | "shortlog"
                    | "diff" | "diff-files" | "diff-index" | "diff-tree" | "range-diff"
                    | "stash" | "blame" | "annotate")
            {
                skip_value |= matches!(t, "--decorate-refs" | "--decorate-refs-exclude"
                    | "-L" | "-S" | "-G" | "-n" | "--grep" | "--grep-reflog" | "--author"
                    | "--committer" | "--since" | "--since-as-filter" | "--until" | "--after"
                    | "--before" | "--format" | "--pretty" | "--date" | "--max-count" | "--skip"
                    | "--diff-filter" | "--find-object" | "--encoding" | "--glob" | "--exclude"
                    | "-I" | "-O")
                    || ["--ignore-matching-lines", "--line-prefix", "--src-prefix", "--dst-prefix",
                        "--anchored", "--rotate-to", "--skip-to",
                        "--contents", "--ignore-rev", "--ignore-revs-file"]
                        .iter().any(|opt| long_option_prefix(t, opt))
                    // --word-diff itself takes an optional mode only with '='.
                    || (t.starts_with("--word-diff-") && long_option_prefix(t, "--word-diff-regex"));
            }
            let name = long_name(t);
            let forbidden = match sub {
                "blame" | "annotate" => (consumed_separator && flags.contains('o'))
                    || long_option_prefix(name, "--output"),
                "grep" => flags.contains('O') || long_option_prefix(name, "--open-files-in-pager")
                    || long_option_prefix(name, "--ext-diff") || long_option_prefix(name, "--textconv"),
                // Singular --filter takes a value. Abbreviations can select --filters.
                "cat-file" => long_option_prefix(name, "--textconv")
                    || (name != "--filter" && long_option_prefix(name, "--filters")),
                "hash-object" => short_flags(t, "").0.contains('w'),
                "interpret-trailers" => long_option_prefix(name, "--in-place"),
                "fsck" | "fsck-objects" => long_option_prefix(name, "--lost-found"),
                _ => false,
            };
            if forbidden || matches!(name, "--output" | "--ext-diff" | "--textconv" | "--open-files-in-pager") {
                self.deny(format!("git {} option '{}' may write files or run external helpers", sub, a.text));
                return;
            }
        }
        if !git_subcommand_is_readonly(sub, sub_args) {
            self.deny(format!("git subcommand '{}' is not read-only", sub));
        }
    }
}

fn redir_op_str(op: &RedirOp) -> &'static str {
    match op {
        RedirOp::Out => ">",
        RedirOp::Append => ">>",
        RedirOp::In => "<",
        RedirOp::InOut => "<>",
        RedirOp::DupOut => ">&",
        RedirOp::DupIn => "<&",
        RedirOp::AndOut => "&>",
        RedirOp::AndAppend => "&>>",
        RedirOp::Clobber => ">|",
        RedirOp::HereDoc => "<<",
        RedirOp::HereString => "<<<",
    }
}

fn is_safe_output(s: &str) -> bool {
    matches!(s, "/dev/null" | "/dev/stdout") || (cfg!(windows) && s.eq_ignore_ascii_case("NUL"))
}

fn is_fd_dup_target(s: &str) -> bool {
    if s == "-" {
        return true;
    }
    let digits = s.strip_suffix('-').unwrap_or(s);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn has_glob_meta(s: &str) -> bool {
    s.bytes().any(|b| matches!(b, b'*' | b'?' | b'['))
        || s.contains("@(")
        || s.contains("!(")
        || s.contains("+(")
}

fn has_brace_exp_meta(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            let mut j = i + 1;
            let mut depth = 1usize;
            let mut saw_sep = false;
            while j < bytes.len() && depth > 0 {
                match bytes[j] {
                    b'{' => depth += 1,
                    b'}' => depth -= 1,
                    b',' if depth == 1 => saw_sep = true,
                    b'.' if depth == 1 && j + 1 < bytes.len() && bytes[j + 1] == b'.' => saw_sep = true,
                    _ => {}
                }
                j += 1;
            }
            if depth == 0 && saw_sep {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn starts_with_glob_or_dash(s: &str) -> bool {
    matches!(s.as_bytes().first(), Some(b'*' | b'?' | b'[' | b'-'))
        || s.starts_with("@(")
        || s.starts_with("!(")
        || s.starts_with("+(")
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn long_name(t: &str) -> &str {
    t.split_once('=').map_or(t, |(name, _)| name)
}

// Return the short flags up to and including the first value-taking one,
// and whether its value must come from the following argument.
fn short_flags<'a>(t: &'a str, takes_value: &str) -> (&'a str, bool) {
    let Some(flags) = t.strip_prefix('-').filter(|s| !s.starts_with('-')) else {
        return ("", false);
    };
    for (i, b) in flags.bytes().enumerate() {
        if takes_value.as_bytes().contains(&b) {
            return (&flags[..=i], i + 1 == flags.len());
        }
    }
    (flags, false)
}

/// Strictly inspect a `sed` script for commands/flags that write files, read external files,
/// or execute shell commands (`e`, `w`, `W`, `r`, `R`, `s///e`, `s///w`, `s///W`). Fail-closed.
fn sed_script_is_dangerous(prog: &str) -> bool {
    let chars: Vec<char> = prog.chars().collect();
    let n = chars.len();
    let mut i = 0usize;

    enum Field { Regex, Plain }
    let skip_delim = |i: &mut usize, delim: char, field: Field| -> bool {
        let mut in_br = false;
        while *i < n {
            let ch = chars[*i];
            if !in_br && ch == delim {
                *i += 1;
                return true;
            }
            if ch == '\\' && *i + 1 < n && !(in_br && chars[*i + 1] == ']') {
                *i += 2;
                continue;
            }
            if matches!(field, Field::Regex) && !in_br && ch == '[' {
                in_br = true;
                *i += 1;
                if *i < n && chars[*i] == '^' {
                    *i += 1;
                }
                if *i < n && chars[*i] == ']' {
                    *i += 1;
                }
                continue;
            }
            if in_br {
                if ch == '[' && *i + 1 < n && matches!(chars[*i + 1], ':' | '.' | '=') {
                    let kind = chars[*i + 1];
                    *i += 2;
                    while *i < n {
                        let cc = chars[*i];
                        *i += 1;
                        if cc == kind && *i < n && chars[*i] == ']' {
                            *i += 1;
                            break;
                        }
                    }
                    continue;
                }
                if ch == ']' {
                    in_br = false;
                }
            }
            *i += 1;
        }
        false
    };

    while i < n {
        while i < n && matches!(chars[i], ' ' | '\t' | ';' | '\n' | '\r' | '{' | '}') {
            i += 1;
        }
        if i >= n {
            break;
        }
        if chars[i] == '#' {
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        // Skip addresses (`1`, `$`, `/re/`, `\c re c`, `,`, `~`, `+`, `!`)
        while i < n {
            while i < n && matches!(chars[i], ' ' | '\t') {
                i += 1;
            }
            if i >= n {
                break;
            }
            let ch = chars[i];
            if ch.is_ascii_digit() || matches!(ch, '$' | ',' | '~' | '+' | '!') {
                i += 1;
                continue;
            }
            if ch == '/' || (ch == '\\' && i + 1 < n) {
                if ch == '\\' { i += 1; }
                let d = chars[i];
                i += 1;
                if !skip_delim(&mut i, d, Field::Regex) {
                    return true;
                }
                while i < n && matches!(chars[i], 'I' | 'M') {
                    i += 1;
                }
                continue;
            }
            break;
        }
        if i >= n {
            break;
        }
        let cmd = chars[i];
        i += 1;
        if matches!(cmd, '{' | '}' | ';' | '\n' | '\r') {
            continue;
        }
        if matches!(cmd, 'e' | 'w' | 'W' | 'r' | 'R') {
            return true;
        }
        if cmd == 's' || cmd == 'y' {
            if i >= n {
                return true;
            }
            let delim = chars[i];
            i += 1;
            if !skip_delim(&mut i, delim, if cmd == 's' { Field::Regex } else { Field::Plain }) {
                return true;
            }
            if !skip_delim(&mut i, delim, Field::Plain) {
                return true;
            }
            if cmd == 's' {
                while i < n && !matches!(chars[i], ';' | '\n' | '\r' | '}' | '#') {
                    // Only non-effectful, recognized substitution flags are safe.
                    if !matches!(chars[i], 'g' | 'p' | 'i' | 'I' | 'm' | 'M' | '0'..='9' | ' ' | '\t') {
                        return true;
                    }
                    i += 1;
                }
            }
            continue;
        }
        if matches!(cmd, 'a' | 'i' | 'c') {
            // read_text_arg consumes an optional leading backslash before scanning text.
            while i < n && matches!(chars[i], ' ' | '\t') { i += 1; }
            if i < n && chars[i] == '\\' {
                i += 1;
                if i < n && chars[i] == '\r' { i += 1; }
                if i < n && chars[i] == '\n' { i += 1; }
            }
            while i < n {
                if chars[i] == '\\' && i + 1 < n {
                    // GNU sed rejects recursive escaping after \c. Do not
                    // trust a continuation across this ambiguous boundary.
                    if chars[i + 1..].starts_with(&['c', '\\']) && chars.get(i + 3) != Some(&'\\') {
                        return true;
                    }
                    i += if chars[i + 1..].starts_with(&['\r', '\n']) { 3 } else { 2 };
                    continue;
                }
                if chars[i] == '\n' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        while i < n && !matches!(chars[i], ';' | '\n' | '\r' | '}') {
            i += 1;
        }
    }
    false
}

/// Strictly inspect an `awk` script for shell execution (`system`, `|`, `|&`, `getline`)
/// or file output redirection (`>>`, or unparenthesized `>` inside `print`/`printf`). Fail-closed.
fn awk_script_danger(src: &str) -> Option<&'static str> {
    let bytes = src.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    let mut operand = false;
    let mut control_keyword = false;
    let mut parens = Vec::new();
    let mut label_pos = true;
    // Some(depth) while scanning print arguments. Parenthesized '>' is a comparison.
    let mut print_depth: Option<usize> = None;
    let mut continues = false;
    let mut line_break = false;

    while i < n {
        let ch = bytes[i];
        if ch == b'\\' && i + 1 < n && bytes[i + 1] == b'\n' {
            i += 2;
            continue;
        }
        if ch == b'\\' && i + 2 < n && bytes[i + 1] == b'\r' && bytes[i + 2] == b'\n' {
            i += 3;
            continue;
        }
        if matches!(ch, b' ' | b'\t' | b'\r') {
            i += 1;
            continue;
        }
        if ch == b'#' {
            while i < n && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if ch == b'\n' {
            control_keyword = false;
            line_break = !continues && print_depth == Some(0);
            i += 1;
            operand = false;
            label_pos = true;
            continue;
        }
        // A source fragment may resume with a redirection or a ternary's colon.
        if line_break && !matches!(ch, b'>' | b':') {
            print_depth = None;
        }
        line_break = false;
        continues = false;
        let after_control = std::mem::take(&mut control_keyword);
        let at_label = label_pos;
        label_pos = matches!(ch, b'{' | b';' | b':');
        if ch == b'"' {
            i += 1;
            while i < n && bytes[i] != b'"' {
                if bytes[i] == b'\\' && i + 1 < n {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if i >= n {
                return Some("awk script has unclosed string literal");
            }
            i += 1;
            operand = true;
            continue;
        }
        if ch == b'/' && !operand {
            i += 1;
            let mut in_br = false;
            while i < n && (bytes[i] != b'/' || in_br) {
                let c = bytes[i];
                if c == b'\n' {
                    return Some("awk script has unclosed regex literal");
                }
                if c == b'\\' && i + 1 < n {
                    i += 2;
                    continue;
                }
                if c == b'[' && !in_br {
                    in_br = true;
                    i += 1;
                    if i < n && bytes[i] == b'^' { i += 1; }
                    if i < n && bytes[i] == b']' { i += 1; }
                    continue;
                }
                if c == b'[' && in_br && i + 1 < n && bytes[i + 1] == b':' {
                    i += 2;
                    while i < n && !(bytes[i] == b']' && bytes[i - 1] == b':') {
                        i += 1;
                    }
                    if i < n { i += 1; }
                    continue;
                }
                if c == b']' && in_br {
                    in_br = false;
                }
                i += 1;
            }
            if i >= n {
                return Some("awk script has unclosed regex literal");
            }
            i += 1;
            operand = true;
            continue;
        }
        // Keep byte offsets for slicing, but consume whole Unicode identifiers like awk.
        let first = src[i..].chars().next().unwrap();
        if first.is_alphabetic() || first == '_' {
            let start = i;
            for c in src[start..].chars() {
                if !c.is_alphanumeric() && c != '_' { break; }
                i += c.len_utf8();
            }
            let word = &src[start..i];
            control_keyword = matches!(word, "if" | "while" | "for");
            if matches!(word, "ARGV" | "ARGC") {
                return Some("awk ARGV/ARGC may change the input file list");
            }
            if word == "system" {
                return Some("awk system() executes shell commands");
            }
            if word == "getline" {
                return Some("awk getline is fail-closed in read-only mode");
            }
            if matches!(word, "print" | "printf") {
                print_depth = Some(0);
            }
            // Match awk's regex_ok: switch is a name, and case is special only at a label.
            continues = word == "in";
            operand = match word {
                "case" => !at_label,
                "return" | "print" | "printf" | "if" | "else" | "while" | "for" | "do"
                | "in" | "delete" | "exit" | "next" | "nextfile" | "BEGIN" | "END"
                | "BEGINFILE" | "ENDFILE" | "function" | "func" | "break" | "continue" => false,
                _ => true,
            };
            continue;
        }
        if ch.is_ascii_digit() || (ch == b'.' && i + 1 < n && bytes[i + 1].is_ascii_digit()) {
            // Match the applet's token boundaries: a number may abut an identifier.
            if ch == b'0' && matches!(bytes.get(i + 1), Some(b'x' | b'X'))
                && bytes.get(i + 2).is_some_and(u8::is_ascii_hexdigit)
            {
                i += 2;
                while i < n && bytes[i].is_ascii_hexdigit() {
                    i += 1;
                }
            } else {
                while i < n && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                    i += 1;
                }
                if matches!(bytes.get(i), Some(b'e' | b'E')) {
                    let mut exp = i + 1;
                    if matches!(bytes.get(exp), Some(b'+' | b'-')) {
                        exp += 1;
                    }
                    if bytes.get(exp).is_some_and(u8::is_ascii_digit) {
                        i = exp + 1;
                        while i < n && bytes[i].is_ascii_digit() {
                            i += 1;
                        }
                    }
                }
            }
            operand = true;
            continue;
        }
        if i + 1 < n && ((ch == b'+' && bytes[i + 1] == b'+') || (ch == b'-' && bytes[i + 1] == b'-')) {
            i += 2;
            operand = true;
            continue;
        }
        let next = bytes.get(i + 1);
        match ch {
            b'@' => return Some("awk '@' directive (@load/@include) is fail-closed in read-only mode"),
            b';' | b'}' => print_depth = None,
            b'(' => {
                parens.push(after_control);
                print_depth = print_depth.map(|d| d + 1);
            }
            b')' => print_depth = print_depth.map(|d| d.saturating_sub(1)),
            b'|' if next == Some(&b'|') => i += 1,
            b'|' => return Some("awk pipe/coprocess '|' executes external commands"),
            b'>' if next == Some(&b'>') => return Some("awk append redirection '>>' writes to a file"),
            b'>' if next != Some(&b'=') && print_depth == Some(0) => {
                return Some("awk output redirection '>' writes to a file");
            }
            _ => {}
        }
        continues = matches!(ch, b',' | b'?' | b':' | b'&' | b'|' | b'+' | b'-' | b'*' | b'/'
            | b'%' | b'^' | b'!' | b'~' | b'=' | b'<' | b'>' | b'[' | b'$');
        operand = matches!(ch, b']' | b'$') || (ch == b')' && !parens.pop().unwrap_or(false));
        i += first.len_utf8();
    }
    None
}

// Keep in sync with diff::LONG_OPTIONS, including ambiguous prefixes.
const DIFF_OPTIONS: &[&str] = &[
    "--binary", "--brief", "--color", "--context", "--ed", "--exclude", "--exclude-from",
    "--expand-tabs", "--from-file", "--help", "--horizon-lines", "--ifdef", "--ignore-all-space",
    "--ignore-blank-lines", "--ignore-case", "--ignore-file-name-case", "--ignore-matching-lines",
    "--ignore-space-change", "--ignore-tab-expansion", "--ignore-trailing-space", "--initial-tab",
    "--label", "--left-column", "--line-format", "--minimal", "--new-file", "--no-dereference",
    "--no-ignore-file-name-case", "--normal", "--paginate", "--palette", "--rcs", "--recursive",
    "--report-identical-files", "--show-c-function", "--show-function-line", "--side-by-side",
    "--speed-large-files", "--starting-file", "--strip-trailing-cr", "--suppress-blank-empty",
    "--suppress-common-lines", "--tabsize", "--text", "--to-file", "--unidirectional-new-file",
    "--unified", "--version", "--width", "--old-group-format", "--new-group-format",
    "--changed-group-format", "--unchanged-group-format", "--new-line-format", "--old-line-format",
    "--unchanged-line-format",
];

// Keep in sync with text::sort_limit_with_ctx. Resolving against only the
// unsafe subset would incorrectly reject safe abbreviations like --che.
const SORT_OPTIONS: &[&str] = &[
    "--reverse", "--numeric-sort", "--general-numeric-sort", "--human-numeric-sort",
    "--month-sort", "--random-sort", "--version-sort", "--ignore-case",
    "--ignore-leading-blanks", "--dictionary-order", "--ignore-nonprinting",
    "--unique", "--stable", "--zero-terminated", "--merge", "--check", "--output",
    "--key", "--field-separator", "--buffer-size", "--temporary-directory",
    "--files0-from", "--parallel", "--sort", "--random-source", "--batch-size",
    "--debug", "--compress-program", "--help", "--version",
];

fn command_query(args: &[WordInfo]) -> bool {
    for (i, a) in args.iter().enumerate() {
        if a.dynamic || a.has_unquoted_glob { return false; }
        if a.text == "--" { return i + 1 == args.len(); }
        let Some(flags) = a.text.strip_prefix('-') else { return false };
        if flags.is_empty() || !flags.bytes().all(|b| b"pvV".contains(&b)) { return false; }
        if flags.contains(['v', 'V']) { return true; }
    }
    true
}

fn env_query(args: &[WordInfo]) -> bool {
    if args.iter().any(|a| a.dynamic || a.has_unquoted_glob) { return false; }
    let mut options = true;
    let mut it = args.iter().map(|a| a.text.as_str());
    while let Some(arg) = it.next() {
        if options && arg.starts_with('-') {
            let unset = match arg {
                "--" => { options = false; continue; }
                "-" | "--ignore-environment" | "--null" => continue,
                "--unset" => it.next(),
                _ if arg.starts_with("--") => arg.strip_prefix("--unset="),
                _ => {
                    let rest = arg[1..].trim_start_matches(['i', '0']);
                    if rest.is_empty() { continue; }
                    if rest == "u" { it.next() } else { rest.strip_prefix('u') }
                }
            };
            if !unset.is_some_and(crate::parser::is_name) { return false; }
            continue;
        }
        options = false;
        let Some((name, _)) = arg.split_once('=') else { return false };
        if !crate::parser::is_name(name) { return false; }
        let key = name.to_ascii_uppercase();
        if matches!(key.as_str(), "SIMPLE_BACKUP_SUFFIX" | "PATH" | "PATHEXT" | "COMSPEC" | "IFS"
            | "ENV" | "BASH_ENV" | "BASH_ALIASES" | "BASH_LOADABLES_PATH" | "SHELLOPTS" | "BASHOPTS"
            | "PS4" | "PROMPT_COMMAND" | "CDPATH" | "GLOBIGNORE" | "HOME" | "USERPROFILE" | "TMPDIR"
            | "TEMP" | "TMP" | "XDG_CONFIG_HOME" | "EDITOR" | "VISUAL" | "PAGER" | "MANPAGER" | "BROWSER"
            | "LESSOPEN" | "LESSCLOSE" | "NODE_OPTIONS" | "NODE_PATH" | "NODE_REPL_EXTERNAL_MODULE"
            | "RUSTC_WRAPPER" | "MAKEFLAGS" | "GNUMAKEFLAGS" | "GOFLAGS" | "DOTNET_STARTUP_HOOKS"
            | "JAVA_TOOL_OPTIONS" | "_JAVA_OPTIONS")
            || ["LD_", "DYLD_", "PYTHON", "PERL", "RUBY", "GEM_", "GIT_", "NPM_CONFIG_", "SSH_",
                "BASH_FUNC_", "CARGO_", "FLASH_SH_"].iter().any(|prefix| key.starts_with(prefix))
        {
            return false;
        }
    }
    true
}

fn long_option_prefix(name: &str, option: &str) -> bool {
    name.starts_with("--") && name.len() > 2 && option.starts_with(name)
}

// Without an explicit query mode, even two ordinary operands can set a value.
fn git_config_query(args: &[WordInfo]) -> bool {
    let (mut arity, args) = match args.split_first() {
        Some((cmd, rest)) if cmd.text == "list" => (Some((0, 0)), rest),
        Some((cmd, rest)) if cmd.text == "get" => (Some((1, 1)), rest),
        _ => (None, args),
    };
    let mut pos = 0;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let t = a.text.as_str();
        let query = match t {
            "--" => {
                pos += it.len();
                break;
            }
            "--list" => (0, 0),
            "--all" if arity == Some((1, 1)) => continue,
            "--get-color" | "--get-colorbool" | "--get" | "--get-all" | "--get-regexp" => (1, 2),
            "--get-urlmatch" => (2, 2),
            "--file" | "--blob" | "--type" | "--default" => {
                if it.next().is_none() {
                    return false;
                }
                continue;
            }
            "--local" | "--global" | "--system" | "--worktree" | "--includes" | "--no-includes"
            | "--name-only" | "--show-names" | "--show-origin" | "--show-scope" | "--null" | "--fixed-value"
            | "--bool" | "--int" | "--bool-or-int" | "--path" | "--expiry-date" | "--no-type" => continue,
            _ if matches!(long_name(t), "--file" | "--blob" | "--type" | "--default") => continue,
            _ if t.starts_with("--") => return false,
            _ if t.starts_with('-') && t != "-" => {
                let (flags, needs_arg) = short_flags(t, "f");
                if !flags.bytes().all(|b| b"flz".contains(&b)) || (needs_arg && it.next().is_none()) {
                    return false;
                }
                if !flags.contains('l') {
                    continue;
                }
                (0, 0)
            }
            _ => {
                pos += 1;
                continue;
            }
        };
        if arity.replace(query).is_some() {
            return false;
        }
    }
    arity.is_some_and(|(min, max)| (min..=max).contains(&pos))
}

fn git_subcommand_is_readonly(sub: &str, args: &[WordInfo]) -> bool {
    const GIT_RO_SUBS: &[&str] = &[
        "status", "log", "diff", "show", "blame", "annotate", "ls-files", "ls-tree",
        "rev-parse", "rev-list", "cat-file", "describe", "shortlog", "whatchanged",
        "show-branch", "show-ref", "for-each-ref", "name-rev", "merge-base",
        "count-objects", "diff-files", "diff-index", "diff-tree", "range-diff",
        "cherry", "check-ignore", "check-attr", "check-mailmap", "check-ref-format",
        "var", "version", "grep", "verify-commit", "verify-tag", "verify-pack",
        "get-tar-commit-id", "column", "stripspace", "show-index", "patch-id",
        "fsck", "fsck-objects", "interpret-trailers", "hash-object",
    ];
    if GIT_RO_SUBS.contains(&sub) {
        return true;
    }
    let first = args.first().map(|w| w.text.as_str()).unwrap_or("");
    match sub {
        "stash" => matches!(first, "list" | "show"),
        "worktree" => first == "list",
        "remote" => args.iter().all(|a| matches!(a.text.as_str(), "-v" | "--verbose")) || first == "get-url",
        "reflog" => {
            if matches!(first, "show" | "exists") {
                return true;
            }
            let mut it = args.iter();
            while let Some(a) = it.next() {
                if matches!(a.text.as_str(), "-n" | "--max-count" | "--skip") {
                    if !it.next().is_some_and(|v| is_digits(&v.text)) {
                        return false;
                    }
                } else if !a.text.starts_with('-') {
                    return a.text == "HEAD" && it.len() == 0;
                }
            }
            true
        }
        "replace" => matches!(first, "-l" | "--list"),
        "notes" => {
            let mut it = args.iter();
            while let Some(a) = it.next() {
                if a.text == "--ref" {
                    if it.next().is_none() {
                        return false;
                    }
                } else if !a.text.starts_with("--ref=") {
                    return matches!(a.text.as_str(), "list" | "show" | "get-ref");
                }
            }
            true
        }
        "config" => git_config_query(args),
        "submodule" => {
            let mut subcommand = None;
            for a in args {
                let t = a.text.as_str();
                if t == "--" {
                    // Only an explicit query makes the remaining arguments paths.
                    break;
                }
                if !t.starts_with('-') {
                    subcommand.get_or_insert(t);
                } else if !matches!(t, "-q" | "--quiet" | "--cached" | "--recursive") {
                    return false;
                }
            }
            matches!(subcommand, Some("status" | "summary"))
        }
        "symbolic-ref" => {
            let mut pos = 0;
            let mut after_dd = false;
            for a in args {
                if a.has_unquoted_glob {
                    return false;
                }
                let t = a.text.as_str();
                if !after_dd && t == "--" {
                    after_dd = true;
                } else if !after_dd && t.starts_with('-') && t != "-" {
                    if !matches!(t, "-q" | "--quiet" | "--short" | "--recurse" | "--no-recurse") {
                        return false;
                    }
                } else {
                    pos += 1;
                }
            }
            pos <= 1
        }
        "branch" | "tag" => {
            let mut has_list = false;
            let mut pos = 0;
            let mut it = args.iter().peekable();
            while let Some(a) = it.next() {
                let t = a.text.as_str();
                if t == "--" {
                    pos += it.len();
                    break;
                }
                if !t.starts_with('-') || t == "-" {
                    pos += 1;
                } else if matches!(t, "-l" | "--list") || (sub == "tag" && matches!(t, "-v" | "--verify")) {
                    has_list = true;
                } else if matches!(t,
                    "--contains" | "--no-contains" | "--merged" | "--no-merged" | "--points-at")
                {
                    // A single revision may follow, never consume a flag or an expanding glob.
                    if it.peek().is_some_and(|v| !v.text.starts_with('-') && !v.has_unquoted_glob) {
                        it.next();
                    }
                } else if matches!(t, "--sort" | "--format") {
                    if it.next().is_none() {
                        return false;
                    }
                } else if sub == "tag" && matches!(t, "-n" | "-ln" | "-li") {
                    has_list |= t.contains('l');
                    if t.ends_with('n') && it.peek().is_some_and(|a| is_digits(&a.text)) {
                        it.next();
                    }
                } else if sub == "branch" && !t.starts_with("--") {
                    let flags = &t[1..];
                    if !flags.bytes().all(|b| b"arvliq".contains(&b)) {
                        return false;
                    }
                    has_list |= flags.contains('l');
                } else {
                    // Optional long-option arguments may only be attached with '='.
                    let common = matches!(t, "-i" | "--ignore-case" | "--no-color" | "--no-column" | "--omit-empty")
                        || matches!(long_name(t), "--contains" | "--no-contains" | "--merged" | "--no-merged"
                            | "--points-at" | "--abbrev" | "--sort" | "--format" | "--column" | "--color");
                    let specific = if sub == "branch" {
                        matches!(t, "--all" | "--remotes" | "--verbose" | "--quiet" | "--show-current" | "--no-abbrev")
                    } else {
                        t.strip_prefix("-n").is_some_and(is_digits)
                    };
                    if !common && !specific {
                        return false;
                    }
                }
            }
            pos == 0 || has_list
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ro_ok(src: &str) {
        let (rep, code) = analyze(src, CheckMode::ReadOnly);
        assert_eq!(code, 0, "expected read-only for `{src}`, got reasons: {:?}", rep.reasons);
        assert!(rep.safe);
        assert_eq!(rep.verdict, "read-only");
    }

    fn ro_deny(src: &str) {
        let (rep, code) = analyze(src, CheckMode::ReadOnly);
        assert_eq!(code, 1, "expected denied for `{src}`, got safe=true");
        assert!(!rep.safe);
        assert_eq!(rep.verdict, "denied");
        assert!(!rep.reasons.is_empty());
    }

    #[test]
    fn issue_25_acceptance_and_bypasses() {
        // Issue #25 positive read-only examples
        for cmd in [
            "cat file",
            "grep -n x f",
            "head -20 f",
            "find . -maxdepth 2 -name '*.md'",
            "wc -l f",
            "sed -n '1,10p' f",
            "sed -es/a/i/ f",
            "cat a && wc -l a",
            "cat a | grep -n foo | sort | uniq -c | head -20",
            "ls -la src 2>/dev/null",
            "stat Cargo.toml",
            "awk -F, '$3 > 100 || $1 == \"a\" { s += $3 } END { print s }' data.csv",
            "awk -vfoo=1 -e'{ print foo }' data.csv",
            "git status && git diff --stat && git log -n 5 --oneline",
            "git branch -a",
            "git tag -l 'v1.*'",
            "jq -r '.items[] | .name' data.json",
            "if grep -q foo a; then head -5 a; fi",
            "{ cat a; wc -l a; }",
            "grep -n foo src/*.rs",
        ] {
            ro_ok(cmd);
        }

        // Issue #25 negative examples & security bypasses (fail-closed)
        for cmd in [
            "echo x > out.txt",
            "echo x >> out.txt",
            "echo x &> out.txt",
            "cat <> out.txt",
            "sed -i s/a/b/ f",
            "sed --in-place=.bak s/a/b/ f",
            "sed 'w out.txt' f",
            "sed 's/a/b/e' f",
            "sed 's/a/b/w out.txt' f",
            "sed -f script.sed f",
            "cp a b",
            "rm f",
            "mv a b",
            "mkdir d",
            "touch f",
            "tee out.txt",
            "find . -delete",
            "find . -exec rm {} \\;",
            "find . -ok cat {} \\;",
            "find . -fprint out.txt",
            "sort -o out.txt in.txt",
            "sort --compress-program=sh in.txt",
            "uniq in.txt out.txt",
            "uniq *",
            "awk '{ print $1 > \"out.txt\" }' f",
            "awk '{ print $1 >> \"out.txt\" }' f",
            "awk '{ print $1 | \"sh\" }' f",
            "awk 'BEGIN { system(\"rm x\") }'",
            "awk 'BEGIN { \"id\" | getline x }'",
            "awk -f prog.awk f",
            "awk '@load \"rwarray\" { print }' f",
            "awk '@include \"evil.awk\" { print }' f",
            "git commit -m x",
            "git push origin main",
            "git diff --output=out.patch",
            "git -c core.pager=sh log",
            "git -p log",
            "git grep -O sh foo",
            "git config --list --edit",
            "'rm' f",
            "\\sed ''-i s/a/b/ f",
            "git branch new-branch",
            "git branch -d old",
            "git tag v9.9.9",
            "git config user.name foo",
            "cat $(rm x)",
            "cat `rm x`",
            "(cat file)",
            "eval 'cat file'",
            "source script.sh",
            ". script.sh",
            "unknown_cmd arg",
            "x=1 cat file",
            "PATH=/tmp cat file",
            "printf -v x hi",
            "cat $file",
            "sed \"$flag\" f",
            "find . *",
            "cat a &",
            "f() { cat a; }",
            "for f in a b; do cat a; done",
            "while true; do cat a; done",
            "(( 1 + 1 ))",
            "cat ~/secret",
            "/bin/cat file",
            "   # comment only",
        ] {
            ro_deny(cmd);
        }

        // Syntax error -> exit 2
        let (rep, code) = analyze("if true; then echo hi", CheckMode::ReadOnly);
        assert_eq!(code, 2);
        assert_eq!(rep.verdict, "syntax-error");
        assert!(rep.syntax_error.is_some());

        // Inspect mode returns exit 0 on valid syntax even for write commands
        let (rep, code) = analyze("echo hi > out.txt", CheckMode::Inspect);
        assert_eq!(code, 0);
        assert_eq!(rep.verdict, "denied");
        assert!(!rep.safe);
        assert!(rep.to_json().contains("\"verdict\":\"denied\""));
    }
}
