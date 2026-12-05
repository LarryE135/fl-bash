//! Self-written `xargs` subset: -0 -d -n -L -I -r -t (commands run through flash-sh).
use std::io::Read;

fn split_default(s: &str, eof: Option<&str>) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut has = false;
    let mut q: Option<char> = None;
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match q {
            Some(qc) => {
                if c == qc {
                    q = None;
                } else {
                    cur.push(c);
                }
            }
            None => match c {
                '\'' | '"' => {
                    q = Some(c);
                    has = true;
                }
                '\\' => {
                    if let Some(n) = it.next() {
                        cur.push(n);
                        has = true;
                    }
                }
                c if c.is_whitespace() => {
                    if has || !cur.is_empty() {
                        if !has && eof == Some(cur.as_str()) {
                            return out;
                        }
                        out.push(std::mem::take(&mut cur));
                        has = false;
                    }
                }
                c => cur.push(c),
            },
        }
    }
    if has || !cur.is_empty() {
        if !has && eof == Some(cur.as_str()) {
            return out;
        }
        out.push(cur);
    }
    out
}

pub fn main(args: Vec<String>) -> i32 {
    let mut i = 0;
    let mut delim: Option<char> = None;
    let mut maxn: Option<usize> = None;
    let mut maxl: Option<usize> = None;
    let mut maxs: Option<usize> = None;
    let mut repl: Option<String> = None;
    let mut eof_str: Option<String> = None;
    let mut noempty = false;
    let mut trace = false;
    while i < args.len() && args[i].starts_with('-') && args[i].len() > 1 {
        let a = args[i].clone();
        let val = |i: &mut usize, flag: &str| -> Option<String> {
            if a.len() > flag.len() && !a.starts_with("--") {
                Some(a[flag.len()..].to_string())
            } else {
                *i += 1;
                args.get(*i).cloned()
            }
        };
        if a == "-0" || a == "--null" {
            delim = Some('\0');
        } else if a.starts_with("-d") {
            let Some(v) = val(&mut i, "-d") else {
                eprintln!("xargs: option requires an argument -- 'd'");
                return 1;
            };
            delim = Some(match v.as_str() {
                "\\n" => '\n',
                "\\t" => '\t',
                "\\0" => '\0',
                _ => v.chars().next().unwrap_or('\n'),
            });
        } else if a.starts_with("-n") {
            match val(&mut i, "-n") {
                Some(v) => match v.parse::<usize>() {
                    Ok(n) if n > 0 => maxn = Some(n),
                    _ => {
                        eprintln!("xargs: invalid number '{}' for -n option", v);
                        return 1;
                    }
                },
                None => {
                    eprintln!("xargs: option requires an argument -- 'n'");
                    return 1;
                }
            }
        } else if a.starts_with("-L") {
            match val(&mut i, "-L") {
                Some(v) => match v.parse::<usize>() {
                    Ok(n) if n > 0 => maxl = Some(n),
                    _ => {
                        eprintln!("xargs: invalid number '{}' for -L option", v);
                        return 1;
                    }
                },
                None => {
                    eprintln!("xargs: option requires an argument -- 'L'");
                    return 1;
                }
            }
        } else if a.starts_with("-I") {
            match val(&mut i, "-I") {
                Some(v) => repl = Some(v),
                None => {
                    eprintln!("xargs: option requires an argument -- 'I'");
                    return 1;
                }
            }
        } else if a == "-i" {
            repl = Some("{}".into());
        } else if a == "-r" || a == "--no-run-if-empty" {
            noempty = true;
        } else if a == "-t" || a == "--verbose" {
            trace = true;
        } else if a.starts_with("-s") {
            match val(&mut i, "-s") {
                Some(v) => match v.parse::<usize>() {
                    Ok(n) if n > 0 => maxs = Some(n),
                    _ => {
                        eprintln!("xargs: invalid number '{}' for -s option", v);
                        return 1;
                    }
                },
                None => {
                    eprintln!("xargs: option requires an argument -- 's'");
                    return 1;
                }
            }
        } else if a.starts_with("-P") {
            match val(&mut i, "-P") {
                Some(v) => {
                    if v.parse::<usize>().is_err() {
                        eprintln!("xargs: invalid number '{}' for -P option", v);
                        return 1;
                    }
                }
                None => {
                    eprintln!("xargs: option requires an argument -- 'P'");
                    return 1;
                }
            }
        } else if a.starts_with("-E") {
            match val(&mut i, "-E") {
                Some(v) => eof_str = if v.is_empty() { None } else { Some(v) },
                None => {
                    eprintln!("xargs: option requires an argument -- 'E'");
                    return 1;
                }
            }
        } else if let Some(v) = a.strip_prefix("--eof=") {
            eof_str = if v.is_empty() { None } else { Some(v.to_string()) };
        } else if a == "--eof" {
            eof_str = Some("_".into());
        } else if a == "--" {
            i += 1;
            break;
        } else {
            eprintln!("xargs: invalid option -- '{}'", a.trim_start_matches('-'));
            return 1;
        }
        i += 1;
    }
    let mut cmd: Vec<String> = args[i..].to_vec();
    if cmd.is_empty() {
        cmd.push("echo".into());
    }
    let mut input = String::new();
    let mut raw = vec![];
    let _ = std::io::stdin().read_to_end(&mut raw);
    input.push_str(&String::from_utf8_lossy(&raw));
    let mut st = 0;
    let run = |argv: Vec<String>, st: &mut i32| {
        if trace {
            eprintln!("{}", argv.join(" "));
        }
        let r = crate::applets::find::run_cmd(&argv);
        if r == 255 {
            *st = 124;
        } else if r != 0 {
            *st = 123;
        }
    };
    if let Some(r) = repl {
        for line in input.split(delim.unwrap_or('\n')) {
            let line = line.trim_end_matches('\r');
            let line = if delim.is_none() { line.trim() } else { line };
            if line.is_empty() {
                continue;
            }
            if delim.is_none() && eof_str.as_deref() == Some(line) {
                break;
            }
            let argv: Vec<String> = cmd.iter().map(|c| c.replace(&r, line)).collect();
            run(argv, &mut st);
        }
        return st;
    }
    let items: Vec<String> = match delim {
        Some(d) => {
            let mut v: Vec<String> = input.split(d).map(|s| s.to_string()).collect();
            if v.last().map_or(false, |s| s.is_empty()) {
                v.pop();
            }
            v
        }
        None => {
            if let Some(l) = maxl {
                // group by lines, honoring -E
                let mut lines: Vec<&str> = Vec::new();
                for ln in input.lines() {
                    if ln.trim().is_empty() {
                        continue;
                    }
                    if eof_str.as_deref() == Some(ln.trim()) {
                        break;
                    }
                    lines.push(ln);
                }
                if lines.is_empty() && !noempty {
                    run(cmd.clone(), &mut st);
                }
                for chunk in lines.chunks(l.max(1)) {
                    let mut argv = cmd.clone();
                    for ln in chunk {
                        argv.extend(split_default(ln, eof_str.as_deref()));
                    }
                    run(argv, &mut st);
                }
                return st;
            }
            split_default(&input, eof_str.as_deref())
        }
    };
    if items.is_empty() {
        if !noempty {
            run(cmd.clone(), &mut st);
        }
        return st;
    }
    let n = maxn.unwrap_or(5000).max(1);
    // -s: GNU counts every argument (command included) plus its terminating NUL
    let base: usize = cmd.iter().map(|c| c.len() + 1).sum();
    let limit = maxs.unwrap_or(usize::MAX);
    if base >= limit {
        eprintln!("xargs: argument line too long");
        return 1;
    }
    let mut k = 0;
    while k < items.len() {
        let mut argv = cmd.clone();
        let mut size = base;
        let mut taken = 0;
        while k < items.len() && taken < n && (taken == 0 || size + items[k].len() + 1 <= limit) {
            if taken == 0 && size + items[k].len() + 1 > limit {
                eprintln!("xargs: argument line too long");
                return 1;
            }
            size += items[k].len() + 1;
            argv.push(items[k].clone());
            k += 1;
            taken += 1;
        }
        run(argv, &mut st);
    }
    st
}
