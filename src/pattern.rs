//! Shell glob patterns: `*`, `?`, `[...]` (with `!`/`^`, ranges and `[:class:]`).
//! Used by `case`, `[[ == ]]`, `${var#pat}` and pathname expansion.

#[derive(Debug, Clone, PartialEq)]
enum ClassItem {
    Ch(char),
    // An unquoted ']' in the first position affects Bash's substitution
    // width scan. An escaped ']' is an ordinary Ch even in that position.
    LeadingClose,
    Range(char, char),
    Named(String),
}

#[derive(Debug, Clone, PartialEq)]
enum P {
    Lit(char),
    Any,
    Star,
    Class(bool, Vec<ClassItem>),
    /// extglob `?(..)` `*(..)` `+(..)` `@(..)` `!(..)`: kind char and the alternatives
    Ext(char, Vec<Vec<P>>),
}

#[derive(Debug, Clone)]
pub struct Pattern {
    toks: Vec<P>,
    pub nocase: bool,
    pub c_locale: bool,
    pub pathname: bool,
    pub literal_leading_dot: bool,
}

/// Input: characters with a "quoted" flag. Quoted characters always match literally.
pub fn compile(chars: &[(char, bool)]) -> Pattern {
    compile_ext(chars, true)
}

pub fn compile_ext(chars: &[(char, bool)], extglob: bool) -> Pattern {
    let (toks, _) = compile_toks(chars, 0, 0, extglob)
        .unwrap_or_else(|| (vec![P::Class(false, vec![])], 0));
    Pattern { toks, nocase: false, c_locale: false, pathname: false, literal_leading_dot: false }
}

/// Return the closing parenthesis and whether every bracket class was closed.
fn ext_close(chars: &[(char, bool)], open: usize) -> Option<(usize, bool)> {
    let mut valid = true;
    let mut depth = 0;
    let mut i = open;
    while i < chars.len() {
        let (c, q) = chars[i];
        if !q {
            match c {
                '\\' => i += 1,
                '[' => {
                    if let Some((_, next)) = parse_class(chars, i) {
                        i = next;
                        continue;
                    }
                    valid = false;
                }
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((i, valid));
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

const MAX_EXTGLOB_DEPTH: usize = 128;

fn compile_toks(chars: &[(char, bool)], start: usize, depth: usize, extglob: bool) -> Option<(Vec<P>, usize)> {
    if depth > MAX_EXTGLOB_DEPTH { return None; }
    let mut toks = vec![];
    let mut i = start;
    while i < chars.len() {
        let (c, q) = chars[i];
        if depth != 0 && !q && (c == '|' || c == ')') {
            return Some((toks, i));
        }
        if extglob && !q && matches!(c, '?' | '*' | '+' | '@' | '!') && i + 1 < chars.len() && chars[i + 1] == ('(', false) {
            if let Some((close, valid)) = ext_close(chars, i + 1) {
                if !valid {
                    // The leading * or ? belongs to the malformed group too.
                    toks.extend(chars[i..=close].iter().map(|&(ch, _)| P::Lit(ch)));
                    i = close + 1;
                    continue;
                }
                let mut alts = vec![];
                let mut j = i + 2;
                loop {
                    let (t, nx) = compile_toks(&chars[..close], j, depth + 1, extglob)?;
                    alts.push(t);
                    if nx < close && chars[nx].0 == '|' {
                        j = nx + 1;
                    } else {
                        break;
                    }
                }
                toks.push(P::Ext(c, alts));
                i = close + 1;
                continue;
            }
        }
        if q {
            toks.push(P::Lit(c));
            i += 1;
            continue;
        }
        match c {
            '*' => {
                if toks.last() != Some(&P::Star) {
                    toks.push(P::Star);
                }
                i += 1;
            }
            '?' => {
                toks.push(P::Any);
                i += 1;
            }
            '\\' if i + 1 < chars.len() => {
                toks.push(P::Lit(chars[i + 1].0));
                i += 2;
            }
            '[' => {
                if let Some((tok, next)) = parse_class(chars, i) {
                    toks.push(tok);
                    i = next;
                } else {
                    toks.push(P::Lit('['));
                    i += 1;
                }
            }
            _ => {
                toks.push(P::Lit(c));
                i += 1;
            }
        }
    }
    Some((toks, i))
}

/// File utilities use fnmatch without Bash extended globs or its extra classes.
pub fn compile_fnmatch(s: &str) -> Pattern {
    let mut p = compile_str_ext(s, false);
    for tok in &mut p.toks {
        if let P::Class(neg, items) = tok {
            items.retain(|i| !matches!(i, ClassItem::Named(n) if matches!(n.as_str(), "ascii" | "word")));
            if items.is_empty() { *neg = false; }
        }
    }
    p
}

pub fn compile_str(s: &str) -> Pattern {
    compile_str_ext(s, true)
}

pub fn compile_str_ext(s: &str, extglob: bool) -> Pattern {
    let v: Vec<(char, bool)> = s.chars().map(|c| (c, false)).collect();
    compile_ext(&v, extglob)
}

// A single-character collating symbol can occupy either end of a range.
// Equivalence classes and named classes are separate bracket items.
fn class_char(chars: &[(char, bool)], i: usize) -> Option<(char, usize)> {
    match &chars[i..] {
        [('[', false), ('.', false), (ch, _), ('.', false), (']', false), ..] => Some((*ch, i + 5)),
        [('\\', false), (ch, _), ..] => Some((*ch, i + 2)),
        [(ch, _), ..] => Some((*ch, i + 1)),
        [] => None,
    }
}

fn parse_class(chars: &[(char, bool)], start: usize) -> Option<(P, usize)> {
    let mut i = start + 1;
    let mut neg = false;
    if i < chars.len() && !chars[i].1 && (chars[i].0 == '!' || chars[i].0 == '^') {
        neg = true;
        i += 1;
    }
    let mut items = vec![];
    let mut first = true;
    while i < chars.len() {
        let (c, q) = chars[i];
        if c == ']' && !q && !first {
            return Some((P::Class(neg, items), i + 1));
        }
        first = false;
        if c == '[' && !q && i + 4 < chars.len()
            && chars[i + 1] == ('=', false)
            && chars[i + 3] == chars[i + 1] && chars[i + 4] == (']', false)
        {
            items.push(ClassItem::Ch(chars[i + 2].0));
            i += 5;
            continue;
        }
        if c == '[' && !q && i + 1 < chars.len() && chars[i + 1].0 == ':' {
            // [:alpha:]
            let mut j = i + 2;
            let mut name = String::new();
            while j + 1 < chars.len() && !(chars[j].0 == ':' && chars[j + 1].0 == ']') {
                name.push(chars[j].0);
                j += 1;
            }
            if j + 1 < chars.len() {
                items.push(ClassItem::Named(name));
                i = j + 2;
                continue;
            }
        }
        let (lo, next) = class_char(chars, i)?;
        i = next;
        if i + 1 < chars.len() && chars[i] == ('-', false) && chars[i + 1] != (']', false) {
            let (hi, next) = class_char(chars, i + 1)?;
            items.push(ClassItem::Range(lo, hi));
            i = next;
        } else if c == ']' && !q {
            items.push(ClassItem::LeadingClose);
        } else {
            items.push(ClassItem::Ch(lo));
        }
    }
    None
}

fn class_alnum(ch: char, c_locale: bool) -> bool {
    if c_locale || ch.is_ascii() {
        return ch.is_ascii_alphanumeric();
    }
    // Unicode Decimal_Number excludes other numeric characters such as ².
    static DECIMAL: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\d").unwrap());
    ch.is_alphabetic() || (ch.is_numeric() && DECIMAL.is_match(ch.encode_utf8(&mut [0; 4])))
}

fn class_match(neg: bool, items: &[ClassItem], c: char, nocase: bool, c_locale: bool) -> bool {
    let (cl, cu) = if !nocase {
        (c, c)
    } else if c.is_ascii() || c_locale {
        (c.to_ascii_lowercase(), c.to_ascii_uppercase())
    } else {
        (c.to_lowercase().next().unwrap(), c.to_uppercase().next().unwrap())
    };
    let m = items.iter().any(|it| match it {
        ClassItem::Ch(x) => *x == c || (nocase && if c_locale || (x.is_ascii() && c.is_ascii()) {
            *x == cl || *x == cu
        } else {
            x.to_lowercase().eq(c.to_lowercase())
        }),
        ClassItem::LeadingClose => c == ']',
        ClassItem::Range(a, b) => (*a <= c && c <= *b) || (nocase && ((*a <= cl && cl <= *b) || (*a <= cu && cu <= *b))),
        // Invalid bytes can match literal bytes but have no Unicode class.
        ClassItem::Named(_) if c > crate::shell::RAW_BYTE_ESC => false,
        ClassItem::Named(n) => {
            let blank = |ch: char| matches!(ch, ' ' | '\t') || (!c_locale && matches!(ch, '\u{1680}' | '\u{2000}'..='\u{2006}' | '\u{2008}'..='\u{200a}' | '\u{205f}' | '\u{3000}'));
            let alnum = |ch: char| class_alnum(ch, c_locale);
            let graph = |ch: char| if c_locale { ch.is_ascii_graphic() } else { !ch.is_control() && !blank(ch) && !matches!(ch, '\u{2028}' | '\u{2029}') };
            let named = |ch: char| match n.as_str() {
                "alpha" => if c_locale { ch.is_ascii_alphabetic() } else { ch.is_alphabetic() },
                "digit" => ch.is_ascii_digit(),
                "alnum" => alnum(ch),
                "upper" => if c_locale { ch.is_ascii_uppercase() } else { ch.is_uppercase() },
                "lower" => if c_locale { ch.is_ascii_lowercase() } else { ch.is_lowercase() },
                "space" => if c_locale { ch.is_ascii_whitespace() } else { ch != '\u{85}' && ch.is_whitespace() },
                "blank" => blank(ch),
                "punct" => graph(ch) && !alnum(ch),
                "xdigit" => ch.is_ascii_hexdigit(),
                "cntrl" => if c_locale { ch.is_ascii_control() } else { ch.is_control() },
                "print" => if c_locale { matches!(ch, '\x20'..='\x7e') } else { !ch.is_control() },
                "graph" => graph(ch),
                "word" => alnum(ch) || ch == '_',
                "ascii" => ch.is_ascii(),
                _ => false,
            };
            if matches!(n.as_str(), "upper" | "lower") {
                named(c)
            } else {
                named(c) || (nocase && (named(cl) || named(cu)))
            }
        }
    });
    m != neg
}

impl Pattern {
    // Bash's fixed-width substitution scan counts the first ] after
    // negation as a terminator, so it cannot match the actual class width.
    pub fn substitution_width_mismatch(&self) -> bool {
        self.toks.iter().any(|t| matches!(t, P::Class(true, items)
            if matches!(items.first(), Some(ClassItem::LeadingClose))))
            && !self.toks.iter().any(|t| matches!(t, P::Star | P::Ext(..)))
    }

    pub fn has_magic(&self) -> bool {
        self.toks.iter().any(|t| !matches!(t, P::Lit(_)))
    }

    // An unanchored patsub on an empty value requires a leading star.
    pub fn replaces_empty(&self) -> bool {
        matches!(self.toks.first(), Some(P::Star | P::Ext('*', _))) && self.match_chars(&[])
    }

    pub fn has_ext(&self) -> bool {
        self.toks.iter().any(|t| matches!(t, P::Ext(..)))
    }

    pub fn has_star(&self) -> bool {
        self.toks.iter().any(|t| matches!(t, P::Star))
    }

    pub fn len(&self) -> usize {
        self.toks.len()
    }

    pub fn literal(&self) -> String {
        self.toks
            .iter()
            .map(|t| match t {
                P::Lit(c) => *c,
                P::Any => '?',
                P::Star => '*',
                P::Class(..) | P::Ext(..) => '[',
            })
            .collect()
    }

    /// Only optional/repeating groups can be skipped before a literal dot.
    /// An empty alternative in @(...) does not expose the following dot.
    pub fn explicit_dot(&self) -> bool {
        fn leading_dot(tokens: &[P]) -> bool {
            for tok in tokens {
                match tok {
                    P::Lit('.') => return true,
                    P::Ext('?' | '*' | '+' | '@', alts) if alts.iter().any(|alt| leading_dot(alt)) => return true,
                    P::Ext('?' | '*', _) => continue,
                    _ => return false,
                }
            }
            false
        }
        leading_dot(&self.toks)
    }

    pub fn matches(&self, s: &str) -> bool {
        if !self.has_ext() && s.is_ascii() {
            return self.match_ascii_bytes(s.as_bytes());
        }
        let v: Vec<char> = s.chars().collect();
        self.match_chars(&v)
    }

    // C locale wildcards consume bytes. Keep multibyte literals intact by
    // expanding their UTF-8 bytes on the pattern side as well.
    pub fn matches_bytes(&self, s: &str) -> bool {
        fn byte_class(items: &[ClassItem]) -> Vec<ClassItem> {
            // Decode runs together so an escaped literal private-use character
            // stays intact even when one half is a range endpoint. In the C
            // locale only the two bytes adjacent to '-' form the range.
            let mut out = Vec::with_capacity(items.len());
            let mut run = String::new();
            let mut lower = None;
            let flush = |run: &mut String, lower: &mut Option<char>, out: &mut Vec<ClassItem>| {
                let bytes = crate::shell::decode_raw_bytes(run);
                let mut chars = bytes.iter().map(|&b| b as char);
                if let Some(lo) = lower.take() {
                    out.push(ClassItem::Range(lo, chars.next().unwrap()));
                }
                out.extend(chars.map(ClassItem::Ch));
                run.clear();
            };
            for item in items {
                match item {
                    ClassItem::Ch(c) => run.push(*c),
                    ClassItem::LeadingClose => run.push(']'),
                    ClassItem::Range(lo, hi) => {
                        run.push(*lo);
                        flush(&mut run, &mut lower, &mut out);
                        let Some(ClassItem::Ch(c)) = out.pop() else { unreachable!() };
                        lower = Some(c);
                        run.push(*hi);
                    }
                    ClassItem::Named(_) => {
                        flush(&mut run, &mut lower, &mut out);
                        out.push(item.clone());
                    }
                }
            }
            flush(&mut run, &mut lower, &mut out);
            out
        }

        fn byte_tokens(tokens: &[P]) -> Vec<P> {
            let mut out = Vec::with_capacity(tokens.len());
            let mut iter = tokens.iter().peekable();
            while let Some(tok) = iter.next() {
                match tok {
                    P::Lit(c) if !c.is_ascii() => {
                        let mut text = c.to_string();
                        while let Some(P::Lit(next)) = iter.peek() {
                            text.push(*next);
                            iter.next();
                        }
                        out.extend(crate::shell::decode_raw_bytes(&text).iter().map(|&b| P::Lit(b as char)));
                    }
                    P::Ext(kind, alts) => out.push(P::Ext(*kind, alts.iter().map(|a| byte_tokens(a)).collect())),
                    P::Class(neg, items) => out.push(P::Class(*neg, byte_class(items))),
                    _ => out.push(tok.clone()),
                }
            }
            out
        }
        let raw = crate::shell::decode_raw_bytes(s);
        let pat = Pattern { toks: byte_tokens(&self.toks), c_locale: true, ..*self };
        if pat.has_ext() {
            pat.match_chars(&raw.iter().map(|&b| b as char).collect::<Vec<_>>())
        } else {
            pat.match_ascii_bytes(&raw)
        }
    }

    fn match_ascii_bytes(&self, s: &[u8]) -> bool {
        let p = &self.toks;
        let (mut pi, mut si) = (0usize, 0usize);
        let mut star: Option<(usize, usize)> = None;
        while si < s.len() {
            if pi < p.len() {
                let c = s[si] as char;
                let ok = match &p[pi] {
                    P::Lit(x) => *x == c || (self.nocase && x.is_ascii() && x.eq_ignore_ascii_case(&c)),
                    P::Any => !self.pathname || c != '/',
                    P::Class(neg, items) => (!self.pathname || c != '/') && class_match(*neg, items, c, self.nocase, self.c_locale),
                    P::Ext(..) => false,
                    P::Star => {
                        star = Some((pi, si));
                        pi += 1;
                        continue;
                    }
                };
                if ok {
                    pi += 1;
                    si += 1;
                    continue;
                }
            }
            if let Some((sp, ss)) = star {
                if self.pathname && s[ss] == b'/' {
                    return false;
                }
                pi = sp + 1;
                si = ss + 1;
                star = Some((sp, ss + 1));
                continue;
            }
            return false;
        }
        while pi < p.len() && p[pi] == P::Star {
            pi += 1;
        }
        pi == p.len()
    }

    #[inline]
    fn seg_match(&self, seg: &[P], s: &[char]) -> bool {
        seg.len() == s.len()
            && seg.iter().zip(s).all(|(t, &c)| one(t, c, self.nocase, self.c_locale))
    }

    fn find_seg_first(&self, seg: &[P], s: &[char], from: usize) -> Option<usize> {
        let m = seg.len();
        if m == 0 {
            return Some(from);
        }
        if from + m > s.len() {
            return None;
        }
        let last_start = s.len() - m;
        if let (P::Lit(c0), false) = (&seg[0], self.nocase) {
            let c0 = *c0;
            for pos in from..=last_start {
                if s[pos] == c0 && (m == 1 || self.seg_match(&seg[1..], &s[pos + 1..pos + m])) {
                    return Some(pos);
                }
            }
            return None;
        }
        (from..=last_start).find(|&pos| self.seg_match(seg, &s[pos..pos + m]))
    }

    fn find_seg_last(&self, seg: &[P], s: &[char], lo: usize, hi_end: usize) -> Option<usize> {
        let m = seg.len();
        if m == 0 {
            return Some(hi_end);
        }
        if lo + m > hi_end {
            return None;
        }
        let max_start = hi_end - m;
        if let (P::Lit(c0), false) = (&seg[0], self.nocase) {
            let c0 = *c0;
            for pos in (lo..=max_start).rev() {
                if s[pos] == c0 && (m == 1 || self.seg_match(&seg[1..], &s[pos + 1..pos + m])) {
                    return Some(pos);
                }
            }
            return None;
        }
        (lo..=max_start).rev().find(|&pos| self.seg_match(seg, &s[pos..pos + m]))
    }

    pub fn match_chars(&self, s: &[char]) -> bool {
        if self.has_ext() {
            return Matcher::run(self, &self.toks, s);
        }
        let p = &self.toks;
        let (mut pi, mut si) = (0usize, 0usize);
        let mut star: Option<(usize, usize)> = None;
        while si < s.len() {
            if pi < p.len() {
                let ok = match &p[pi] {
                    t @ P::Lit(_) => one(t, s[si], self.nocase, self.c_locale),
                    P::Any => !self.pathname || s[si] != '/',
                    P::Class(neg, items) => (!self.pathname || s[si] != '/') && class_match(*neg, items, s[si], self.nocase, self.c_locale),
                    P::Ext(..) => false,
                    P::Star => {
                        star = Some((pi, si));
                        pi += 1;
                        continue;
                    }
                };
                if ok {
                    pi += 1;
                    si += 1;
                    continue;
                }
            }
            if let Some((sp, ss)) = star {
                if self.pathname && s[ss] == '/' {
                    return false;
                }
                pi = sp + 1;
                si = ss + 1;
                star = Some((sp, ss + 1));
                continue;
            }
            return false;
        }
        while pi < p.len() && p[pi] == P::Star {
            pi += 1;
        }
        pi == p.len()
    }

    /// For non-extglob star patterns: returns `(match_len, tail_exhausted)`.
    /// When `tail_exhausted` is true, the segments after the first `*` cannot match anywhere
    /// in the remaining suffix of `s`, so no later starting index can match either.
    pub fn match_prefix_status(&self, s: &[char], longest: bool) -> (Option<usize>, bool) {
        if self.has_ext() {
            let m = if longest {
                (0..=s.len()).rev().find(|&n| self.match_chars(&s[..n]))
            } else {
                (0..=s.len()).find(|&n| self.match_chars(&s[..n]))
            };
            return (m, false);
        }
        if !self.has_star() {
            let l = self.toks.len();
            if s.len() >= l && self.seg_match(&self.toks, &s[..l]) {
                return (Some(l), false);
            }
            return (None, false);
        }
        let mut segs = self.toks.split(|t| *t == P::Star);
        let seg0 = segs.next().unwrap_or(&[]);
        if s.len() < seg0.len() || !self.seg_match(seg0, &s[..seg0.len()]) {
            return (None, false);
        }
        let mut pos = seg0.len();
        let rest: Vec<&[P]> = segs.collect();
        let last_idx = rest.len() - 1;
        for &seg in &rest[..last_idx] {
            let Some(m) = self.find_seg_first(seg, s, pos) else {
                return (None, true);
            };
            pos = m + seg.len();
        }
        let tail = rest[last_idx];
        if tail.is_empty() {
            return (Some(if longest { s.len() } else { pos }), false);
        }
        let hit = if longest {
            self.find_seg_last(tail, s, pos, s.len())
        } else {
            self.find_seg_first(tail, s, pos)
        };
        match hit {
            Some(m) => (Some(m + tail.len()), false),
            None => (None, true),
        }
    }

    /// Length (in chars) of the shortest/longest prefix of `s` matching the pattern.
    pub fn match_prefix(&self, s: &[char], longest: bool) -> Option<usize> {
        self.match_prefix_status(s, longest).0
    }

    /// Start index of the shortest/longest suffix matching.
    pub fn match_suffix(&self, s: &[char], longest: bool) -> Option<usize> {
        if self.has_ext() {
            return if longest {
                (0..=s.len()).find(|&st| self.match_chars(&s[st..]))
            } else {
                (0..=s.len()).rev().find(|&st| self.match_chars(&s[st..]))
            };
        }
        if !self.has_star() {
            let l = self.toks.len();
            return if s.len() >= l && self.seg_match(&self.toks, &s[s.len() - l..]) {
                Some(s.len() - l)
            } else {
                None
            };
        }
        let segs: Vec<&[P]> = self.toks.split(|t| *t == P::Star).collect();
        let seg_last = segs[segs.len() - 1];
        if s.len() < seg_last.len() || !self.seg_match(seg_last, &s[s.len() - seg_last.len()..]) {
            return None;
        }
        let mut hi = s.len() - seg_last.len();
        for &seg in segs[1..segs.len() - 1].iter().rev() {
            hi = self.find_seg_last(seg, s, 0, hi)?;
        }
        let seg0 = segs[0];
        if seg0.is_empty() {
            return Some(if longest { 0 } else { hi });
        }
        if longest {
            self.find_seg_first(seg0, &s[..hi], 0)
        } else {
            self.find_seg_last(seg0, s, 0, hi)
        }
    }
}

fn one(t: &P, c: char, nocase: bool, c_locale: bool) -> bool {
    match t {
        P::Lit(x) => *x == c || (nocase && if c_locale {
            x.eq_ignore_ascii_case(&c)
        } else {
            x.to_lowercase().eq(c.to_lowercase())
        }),
        P::Any => true,
        P::Class(neg, items) => class_match(*neg, items, c, nocase, c_locale),
        _ => false,
    }
}

// Linear pattern progress uses a heap stack. Only entering an alternative
// recurses, so the depth limit is the same syntactic limit as compile_toks.
enum Step {
    Visit(usize, usize),
    Split(usize, usize, usize),
    Failed(usize, usize),
}

struct Matcher<'a> {
    pat: &'a Pattern,
    // Alternatives receive subslices. Only protect the first dot of the original name.
    leading_dot: Option<*const char>,
    // Alternatives can see prefixes with the same start but different ends.
    failed: rustc_hash::FxHashSet<(usize, usize, usize, usize)>,
    steps: usize,
}

impl Matcher<'_> {
    fn run(pat: &Pattern, p: &[P], s: &[char]) -> bool {
        let leading_dot = (pat.literal_leading_dot && s.first() == Some(&'.')).then_some(s.as_ptr());
        let mut m = Matcher { pat, leading_dot, failed: Default::default(), steps: 16_000_000 };
        m.rmatch(p, s, 0).unwrap_or(false)
    }

    // Exhaustion propagates past negation. Treating it as a failed alternative
    // could incorrectly make !(...) succeed.
    fn any_alt(&mut self, alts: &[Vec<P>], s: &[char], depth: usize) -> Option<bool> {
        for alt in alts {
            if self.rmatch(alt, s, depth + 1)? { return Some(true); }
        }
        Some(false)
    }

    fn rmatch(&mut self, p: &[P], s: &[char], depth: usize) -> Option<bool> {
        const MAX_STATES: usize = 512 * 1024;
        if depth > MAX_EXTGLOB_DEPTH { return None; }
        let at_dot = !s.is_empty() && self.leading_dot == Some(s.as_ptr());
        let key = |i: usize, j: usize| {
            (p[i..].as_ptr() as usize, p.len() - i, s[j..].as_ptr() as usize, s.len() - j)
        };
        let mut stack = Vec::new();
        let mut next = Some(Step::Visit(0, 0));
        while let Some(step) = next.take().or_else(|| stack.pop()) {
            self.steps = self.steps.checked_sub(1)?;
            if stack.len() > MAX_STATES || self.failed.len() >= MAX_STATES { return None; }
            let (mut i, mut j) = match step {
                Step::Failed(i, j) => {
                    self.failed.insert(key(i, j));
                    continue;
                }
                Step::Split(i, j, end) => {
                    let P::Ext(kind, alts) = &p[i] else { unreachable!() };
                    if end < s.len() && !(*kind == '!' && self.pat.pathname && s[end] == '/') {
                        stack.push(Step::Split(i, j, end + 1));
                    }
                    if self.any_alt(alts, &s[j..end], depth)? != (*kind == '!') {
                        if end > j && matches!(kind, '*' | '+') {
                            stack.push(Step::Visit(i, end));
                        }
                        next = Some(Step::Visit(i + 1, end));
                    }
                    continue;
                }
                Step::Visit(i, j) => (i, j),
            };
            if at_dot && j == 0 && matches!(p.get(i), Some(P::Any | P::Class(..) | P::Star | P::Ext('!', _))) {
                continue;
            }
            while let Some(t @ (P::Lit(_) | P::Any | P::Class(..))) = p.get(i) {
                self.steps = self.steps.checked_sub(1)?;
                if j == s.len() || (self.pat.pathname && !matches!(t, P::Lit('/')) && s[j] == '/')
                    || !one(t, s[j], self.pat.nocase, self.pat.c_locale)
                {
                    break;
                }
                i += 1;
                j += 1;
            }
            match p.get(i) {
                None if j == s.len() => return Some(true),
                Some(P::Star | P::Ext(..)) => {}
                _ => continue,
            }
            if self.failed.contains(&key(i, j)) { continue; }
            // Record a failure only after all continuations have failed.
            stack.push(Step::Failed(i, j));
            match &p[i] {
                P::Star => {
                    if i + 1 == p.len() {
                        if !self.pat.pathname || !s[j..].contains(&'/') { return Some(true); }
                        continue;
                    }
                    // Bash retries a following negation only at characters, never
                    // by walking the star off the end of a non-empty remainder.
                    let before_neg = matches!(p[i + 1], P::Ext('!', _));
                    if before_neg && j == s.len() { return Some(true); }
                    if j < s.len() && !(self.pat.pathname && s[j] == '/') && !(before_neg && j + 1 == s.len()) {
                        stack.push(Step::Visit(i, j + 1));
                    }
                    next = Some(Step::Visit(i + 1, j));
                }
                P::Ext(kind, alts) => {
                    if i + 1 == p.len() && matches!(kind, '@' | '!' | '?') {
                        if *kind == '?' && j == s.len() { return Some(true); }
                        if *kind == '!' && self.pat.pathname && s[j..].contains(&'/') { continue; }
                        if self.any_alt(alts, &s[j..], depth)? != (*kind == '!') { return Some(true); }
                        continue;
                    }
                    if matches!(kind, '?' | '*') {
                        next = Some(Step::Visit(i + 1, j));
                    }
                    if *kind == '!' || alts.iter().flatten().any(|t| matches!(t, P::Star | P::Ext(..))) {
                        stack.push(Step::Split(i, j, j));
                        continue;
                    }
                    // Literal, class and ? alternatives each have a known width.
                    // Try just those ends, even when the widths differ (a|bc).
                    if i + 1 == p.len() && matches!(kind, '*' | '+') {
                        let width = alts[0].len();
                        if width > 0 && alts.iter().all(|a| a.len() == width) {
                            let mut matched = *kind == '*' || j < s.len();
                            for chunk in s[j..].chunks(width) {
                                if !self.any_alt(alts, chunk, depth)? {
                                    matched = false;
                                    break;
                                }
                            }
                            if matched { return Some(true); }
                            continue;
                        }
                    }
                    for alt in alts {
                        if stack.len() > MAX_STATES { return None; }
                        let end = j + alt.len();
                        if end <= s.len() && self.rmatch(alt, &s[j..end], depth + 1)? {
                            if end > j && matches!(kind, '*' | '+') {
                                stack.push(Step::Visit(i, end));
                            }
                            stack.push(Step::Visit(i + 1, end));
                        }
                    }
                }
                _ => unreachable!(),
            }
        }
        Some(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn basics() {
        assert!(compile_str("*.rs").matches("main.rs"));
        assert!(!compile_str("*.rs").matches("main.rc"));
        assert!(compile_str("a?c").matches("abc"));
        assert!(compile_str("[a-c]x").matches("bx"));
        assert!(!compile_str("[!a-c]x").matches("bx"));
        assert!(compile_str("[[:digit:]]*").matches("9lives"));
        assert!(compile_str("*").matches(""));
        assert!(compile_str("a*b*c").matches("aXXbYYc"));
        let q = compile(&[('*', true)]);
        assert!(q.matches("*") && !q.matches("x"));
    }
    #[test]
    fn extglob_classes() {
        for pat in ["@([)]|x)", "@([])]|x)", "@([!]]|x)", "@([^]]|x)"] {
            assert!(compile_str(pat).matches(")"), "{pat}");
        }
        assert!(!compile_str("!([)])").matches(")"));
        assert!(compile_str("!([)])").matches("x"));
        for (pat, text) in [("[σ]*", "Σigma"), ("[д]*", "Дом"), ("*[É]*", "café"), ("[а-я]", "Д")] {
            let mut p = compile_str(pat);
            p.nocase = true;
            assert!(p.matches(text));
        }
    }
    #[test]
    fn prefix_suffix() {
        let s: Vec<char> = "a/b/c.txt".chars().collect();
        assert_eq!(compile_str("*/").match_prefix(&s, false), Some(2));
        assert_eq!(compile_str("*/").match_prefix(&s, true), Some(4));
        assert_eq!(compile_str(".*").match_suffix(&s, false), Some(5));
    }
}
