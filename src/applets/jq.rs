//! A minimal `jq` (flash-sh's own, used only when no real jq is on PATH).
//!
//! Filters: `.`, `.a.b`, `."a"`, `.[N]`, `.["k"]`, `.[]`, postfix `?`, `|`, `,`, `( )`, literals
//! (numbers, strings, true/false/null), `[ ... ]`, `{k: v, "k": v, k}`, `$name`, comparisons
//! `== != < <= > >=`, `and` `or` `//`, `+ - * / %`, and the functions `keys`, `keys_unsorted`,
//! `length`, `select(f)`, `map(f)`, `not`, `empty`, `type`, `add`, `has(k)`, `to_entries`,
//! `from_entries`, `with_entries(f)`, and the update-assignment operators `|=` `=` `+=` `-=` `*=`
//! `/=` `%=` `//=` on path expressions (`.a`, `.[e]`, `.[]`, `?`, `|`, `,`, `select(f)`, `empty`).
//! Options: -r -j -c -e -n -s, --arg name value, --argjson name json (short flags combine: -rc).
//! Anything else is refused with "jq: error: unsupported ..." and exit status 3.
//!
//! Output follows jq 1.7: 2-space indent, object keys in insertion order, number literals from
//! the input printed as they were written (canonical decimal form), computed numbers in jq's
//! shortest form (1e+17, 1e-05).
use crate::shell::Io;
use std::io::Read;
use std::path::PathBuf;
use std::rc::Rc;

// ------------------------------------------------------------------ values

const SMALL_OBJ_CAP: usize = 4;

enum JObjRepr {
    Small {
        len: u8,
        entries: [std::mem::MaybeUninit<(Rc<str>, J)>; SMALL_OBJ_CAP],
    },
    Heap {
        pairs: Vec<(Rc<str>, J)>,
        index: Option<Box<crate::shell::HashMap<Rc<str>, usize>>>,
    },
}

impl Drop for JObjRepr {
    fn drop(&mut self) {
        if let JObjRepr::Small { len, entries } = self {
            let n = *len as usize;
            *len = 0;
            for entry in &mut entries[..n] {
                unsafe { entry.assume_init_drop() };
            }
        }
    }
}

impl Clone for JObjRepr {
    fn clone(&self) -> Self {
        match self {
            JObjRepr::Small { len, entries } => {
                let mut out = JObjRepr::Small {
                    len: 0,
                    entries: [const { std::mem::MaybeUninit::uninit() }; SMALL_OBJ_CAP],
                };
                if let JObjRepr::Small { len: out_len, entries: out_entries } = &mut out {
                    for i in 0..(*len as usize) {
                        let cloned = unsafe { entries[i].assume_init_ref() }.clone();
                        out_entries[i].write(cloned);
                        *out_len = (i + 1) as u8;
                    }
                }
                out
            }
            JObjRepr::Heap { pairs, index } => JObjRepr::Heap {
                pairs: pairs.clone(),
                index: index.clone(),
            },
        }
    }
}

pub struct JObj {
    repr: JObjRepr,
}

impl Default for JObj {
    #[inline]
    fn default() -> Self {
        Self {
            repr: JObjRepr::Small {
                len: 0,
                entries: [const { std::mem::MaybeUninit::uninit() }; SMALL_OBJ_CAP],
            },
        }
    }
}

impl Clone for JObj {
    #[inline]
    fn clone(&self) -> Self {
        Self { repr: self.repr.clone() }
    }
}

impl std::fmt::Debug for JObj {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.as_slice().iter()).finish()
    }
}

impl std::ops::Deref for JObj {
    type Target = [(Rc<str>, J)];
    #[inline]
    fn deref(&self) -> &Self::Target {
        self.as_slice()
    }
}

impl JObj {
    const HASH_THRESHOLD: usize = 32;

    #[inline]
    fn as_slice(&self) -> &[(Rc<str>, J)] {
        match &self.repr {
            JObjRepr::Small { len, entries } => unsafe {
                std::slice::from_raw_parts(entries.as_ptr() as *const (Rc<str>, J), *len as usize)
            },
            JObjRepr::Heap { pairs, .. } => pairs.as_slice(),
        }
    }

    #[inline]
    fn as_mut_slice(&mut self) -> &mut [(Rc<str>, J)] {
        match &mut self.repr {
            JObjRepr::Small { len, entries } => unsafe {
                std::slice::from_raw_parts_mut(entries.as_mut_ptr() as *mut (Rc<str>, J), *len as usize)
            },
            JObjRepr::Heap { pairs, .. } => pairs.as_mut_slice(),
        }
    }

    #[inline]
    fn with_capacity(cap: usize) -> Self {
        if cap <= SMALL_OBJ_CAP {
            Self::default()
        } else {
            Self {
                repr: JObjRepr::Heap {
                    pairs: Vec::with_capacity(cap),
                    index: None,
                },
            }
        }
    }

    fn from_vec(pairs: Vec<(Rc<str>, J)>) -> Self {
        let index = if pairs.len() >= Self::HASH_THRESHOLD {
            let mut m: crate::shell::HashMap<Rc<str>, usize> =
                crate::shell::HashMap::with_capacity_and_hasher(pairs.len(), Default::default());
            for (i, (k, _)) in pairs.iter().enumerate() {
                m.insert(k.clone(), i);
            }
            Some(Box::new(m))
        } else {
            None
        };
        Self { repr: JObjRepr::Heap { pairs, index } }
    }

    #[inline]
    fn clear(&mut self) {
        match &mut self.repr {
            JObjRepr::Small { len, entries } => {
                let n = *len as usize;
                *len = 0;
                for entry in &mut entries[..n] {
                    unsafe { entry.assume_init_drop() };
                }
            }
            JObjRepr::Heap { pairs, index } => {
                pairs.clear();
                *index = None;
            }
        }
    }

    #[inline]
    fn get(&self, k: &str) -> Option<&J> {
        match &self.repr {
            JObjRepr::Heap { pairs, index: Some(idx) } => idx.get(k).map(|&i| &pairs[i].1),
            _ => self.as_slice().iter().find(|(x, _)| &**x == k).map(|(_, v)| v),
        }
    }

    #[inline]
    fn pos(&self, k: &str) -> Option<usize> {
        match &self.repr {
            JObjRepr::Heap { index: Some(idx), .. } => idx.get(k).copied(),
            _ => self.as_slice().iter().position(|(x, _)| &**x == k),
        }
    }

    #[inline]
    fn insert(&mut self, k: Rc<str>, v: J) {
        match &mut self.repr {
            JObjRepr::Small { len, entries } => {
                let n = *len as usize;
                let sl = unsafe {
                    std::slice::from_raw_parts_mut(entries.as_mut_ptr() as *mut (Rc<str>, J), n)
                };
                for e in sl.iter_mut() {
                    if Rc::ptr_eq(&e.0, &k) || e.0 == k {
                        e.1 = v;
                        return;
                    }
                }
                if n < SMALL_OBJ_CAP {
                    entries[n].write((k, v));
                    *len = (n + 1) as u8;
                    return;
                }
                let mut pairs = Vec::with_capacity(SMALL_OBJ_CAP * 2);
                *len = 0;
                for entry in &mut entries[..SMALL_OBJ_CAP] {
                    pairs.push(unsafe { entry.assume_init_read() });
                }
                pairs.push((k, v));
                self.repr = JObjRepr::Heap { pairs, index: None };
            }
            JObjRepr::Heap { pairs, index } => {
                if let Some(ref mut idx) = index {
                    if let Some(&pos) = idx.get(&k) {
                        pairs[pos].1 = v;
                    } else {
                        let pos = pairs.len();
                        idx.insert(k.clone(), pos);
                        pairs.push((k, v));
                    }
                    return;
                }
                if let Some(e) = pairs.iter_mut().find(|(x, _)| Rc::ptr_eq(x, &k) || *x == k) {
                    e.1 = v;
                    return;
                }
                pairs.push((k, v));
                if pairs.len() == Self::HASH_THRESHOLD {
                    let mut m: crate::shell::HashMap<Rc<str>, usize> =
                        crate::shell::HashMap::with_capacity_and_hasher(Self::HASH_THRESHOLD * 2, Default::default());
                    for (i, (ek, _)) in pairs.iter().enumerate() {
                        m.insert(ek.clone(), i);
                    }
                    *index = Some(Box::new(m));
                }
            }
        }
    }

    fn remove_at(&mut self, i: usize) {
        match &mut self.repr {
            JObjRepr::Small { len, entries } => {
                let n = *len as usize;
                assert!(i < n);
                *len = (n - 1) as u8;
                unsafe {
                    entries[i].assume_init_drop();
                    for j in (i + 1)..n {
                        entries[j - 1].write(entries[j].assume_init_read());
                    }
                }
            }
            JObjRepr::Heap { pairs, index } => {
                pairs.remove(i);
                if pairs.len() < Self::HASH_THRESHOLD {
                    *index = None;
                } else if let Some(ref mut idx) = index {
                    idx.clear();
                    for (j, (ek, _)) in pairs.iter().enumerate() {
                        idx.insert(ek.clone(), j);
                    }
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
pub enum J {
    Null,
    Bool(bool),
    /// value, and the literal text as written in the input (dropped by arithmetic)
    Num(f64, Option<Rc<str>>),
    Str(Rc<str>),
    Arr(Rc<Vec<J>>),
    Obj(Rc<JObj>),
}

impl J {
    fn num(x: f64) -> J {
        J::Num(x, None)
    }
    fn truthy(&self) -> bool {
        !matches!(self, J::Null | J::Bool(false))
    }
    fn kind(&self) -> &'static str {
        match self {
            J::Null => "null",
            J::Bool(_) => "boolean",
            J::Num(..) => "number",
            J::Str(_) => "string",
            J::Arr(_) => "array",
            J::Obj(_) => "object",
        }
    }
    fn rank(&self) -> u8 {
        match self {
            J::Null => 0,
            J::Bool(false) => 1,
            J::Bool(true) => 2,
            J::Num(..) => 3,
            J::Str(_) => 4,
            J::Arr(_) => 5,
            J::Obj(_) => 6,
        }
    }
    fn get(&self, k: &str) -> Option<&J> {
        match self {
            J::Obj(o) => o.get(k),
            _ => None,
        }
    }
}

fn dec_parts(s: &str) -> Option<(bool, String, i64)> {
    let (neg, t) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let (mant, exp) = match t.find(['e', 'E']) {
        Some(p) => (&t[..p], t[p + 1..].parse::<i64>().ok()?),
        None => (t, 0),
    };
    let (ip, fp) = match mant.find('.') {
        Some(p) => (&mant[..p], &mant[p + 1..]),
        None => (mant, ""),
    };
    let mut all = String::with_capacity(ip.len() + fp.len());
    all.push_str(ip);
    all.push_str(fp);
    let trimmed_lead = all.trim_start_matches('0');
    if trimmed_lead.is_empty() {
        return Some((false, String::new(), 0));
    }
    let e = exp.checked_sub(fp.len() as i64)?;
    let adj = e.checked_add(trimmed_lead.len() as i64 - 1)?;
    let sig = trimmed_lead.trim_end_matches('0').to_string();
    Some((neg, sig, adj))
}

#[cold]
#[inline(never)]
fn cmp_num_dec(x: f64, lx: Option<&str>, y: f64, ly: Option<&str>) -> Option<std::cmp::Ordering> {
    use std::cmp::Ordering::*;
    if x.is_nan() || y.is_nan() {
        return None;
    }
    let sx = lx.map(|s| s.to_string()).or_else(|| x.is_finite().then(|| format!("{:e}", x)))?;
    let sy = ly.map(|s| s.to_string()).or_else(|| y.is_finite().then(|| format!("{:e}", y)))?;
    let (na, sa, ea) = dec_parts(&sx)?;
    let (nb, sb, eb) = dec_parts(&sy)?;
    if sa.is_empty() && sb.is_empty() {
        return Some(Equal);
    }
    if sa.is_empty() {
        return Some(if nb { Greater } else { Less });
    }
    if sb.is_empty() {
        return Some(if na { Less } else { Greater });
    }
    if na != nb {
        return Some(if na { Less } else { Greater });
    }
    let mag = ea.cmp(&eb).then_with(|| sa.as_bytes().cmp(sb.as_bytes()));
    Some(if na { mag.reverse() } else { mag })
}

fn cmp_num(x: f64, lx: Option<&str>, y: f64, ly: Option<&str>) -> std::cmp::Ordering {
    if x < y {
        return std::cmp::Ordering::Less;
    }
    if x > y {
        return std::cmp::Ordering::Greater;
    }
    if lx != ly && (lx.is_some() || ly.is_some()) {
        if let Some(ord) = cmp_num_dec(x, lx, y, ly) {
            return ord;
        }
    }
    x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal)
}

/// jq's total order: null < false < true < numbers < strings < arrays < objects.
fn cmp(a: &J, b: &J) -> std::cmp::Ordering {
    use std::cmp::Ordering::*;
    let (ra, rb) = (a.rank(), b.rank());
    if ra != rb {
        return ra.cmp(&rb);
    }
    match (a, b) {
        (J::Num(x, lx), J::Num(y, ly)) => cmp_num(*x, lx.as_deref(), *y, ly.as_deref()),
        (J::Str(x), J::Str(y)) => x.as_bytes().cmp(y.as_bytes()),
        (J::Arr(x), J::Arr(y)) => {
            for (p, q) in x.iter().zip(y.iter()) {
                let c = cmp(p, q);
                if c != Equal {
                    return c;
                }
            }
            x.len().cmp(&y.len())
        }
        (J::Obj(x), J::Obj(y)) => {
            // keys (sorted) first, then the values in key order
            let kx = sorted_keys(x);
            let ky = sorted_keys(y);
            let c = kx.iter().map(|k| k.as_bytes()).cmp(ky.iter().map(|k| k.as_bytes()));
            if c != Equal {
                return c;
            }
            for k in &kx {
                let c = cmp(a.get(k).unwrap(), b.get(k).unwrap());
                if c != Equal {
                    return c;
                }
            }
            Equal
        }
        _ => Equal,
    }
}

fn sorted_keys(o: &[(Rc<str>, J)]) -> Vec<Rc<str>> {
    let mut v: Vec<Rc<str>> = o.iter().map(|(k, _)| k.clone()).collect();
    crate::applets::sort_cold(&mut v, |a, b| a.cmp(b));
    v
}

// ------------------------------------------------------------------ JSON parsing

/// Nesting limits. JSON input: jq 1.7's MAX_PARSING_DEPTH. Output: jq prints values nested
/// deeper than this as `<skipped: too deep>`. Filter text and evaluation get limits of their own
/// so no input or program can run the recursive code off a 1 MiB (Windows main thread) stack.
const MAX_PARSE_DEPTH: usize = 256;
const MAX_PRINT_DEPTH: usize = 256;
const MAX_FILTER_DEPTH: usize = 256;
const MAX_EVAL_DEPTH: u32 = 512;
/// Longest filter accepted, in tokens: bounds how deep an operator chain (`1+1+1...`, `a|b|c...`)
/// can make the syntax tree, which is walked and dropped recursively.
const MAX_FILTER_TOKENS: usize = 10000;

thread_local! {
    static EVAL_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

#[inline]
fn str_cache_slot(b: &[u8], mask: usize) -> usize {
    let len = b.len();
    if len == 0 {
        return 0;
    }
    let h = (b[0] as usize)
        .wrapping_mul(31)
        .wrapping_add(b[len - 1] as usize)
        .wrapping_mul(31)
        .wrapping_add(b[len >> 1] as usize)
        .wrapping_mul(31)
        .wrapping_add(len);
    (h ^ (h >> 8)) & mask
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
    valid_utf8: bool,
    keys: crate::shell::HashMap<Rc<str>, ()>,
    key_cache: Box<[Option<Rc<str>>; 64]>,
    val_cache: Box<[Option<Rc<str>>; 256]>,
    free_objs: Vec<Rc<JObj>>,
}

impl<'a> Parser<'a> {
    fn new(s: &'a [u8]) -> Self {
        Self {
            s,
            i: 0,
            valid_utf8: std::str::from_utf8(s).is_ok(),
            keys: crate::shell::HashMap::default(),
            key_cache: Box::new(std::array::from_fn(|_| None)),
            val_cache: Box::new(std::array::from_fn(|_| None)),
            free_objs: Vec::new(),
        }
    }
    #[inline]
    fn alloc_obj(&mut self) -> Rc<JObj> {
        self.free_objs.pop().unwrap_or_else(|| Rc::new(JObj::default()))
    }
    #[inline]
    fn recycle_obj(&mut self, mut rc: Rc<JObj>) {
        if self.free_objs.len() < 16 {
            if let Some(jo) = Rc::get_mut(&mut rc) {
                jo.clear();
                self.free_objs.push(rc);
            }
        }
    }
    #[inline(always)]
    fn ws(&mut self) {
        let s = self.s;
        let mut i = self.i;
        if i < s.len() && s[i] > b' ' {
            return;
        }
        while i < s.len() && matches!(s[i], b' ' | b'\t' | b'\n' | b'\r') {
            i += 1;
        }
        self.i = i;
    }
    fn line(&self) -> usize {
        1 + self.s[..self.i.min(self.s.len())].iter().filter(|&&b| b == b'\n').count()
    }
    fn err<T>(&self, msg: &str) -> Result<T, String> {
        Err(msg.to_string())
    }
    fn value(&mut self, depth: usize) -> Result<J, String> {
        self.ws();
        let Some(&c) = self.s.get(self.i) else { return self.err("Unfinished JSON term at EOF") };
        // like jq 1.7 (MAX_PARSING_DEPTH 256 on its parser stack, where an array takes 1 slot and
        // an object 2: itself and the key being filled): a `[` / `{` opened with 256 slots in
        // use is refused. Keeps the recursive parser well inside a 1 MiB Windows main stack.
        if depth >= MAX_PARSE_DEPTH && (c == b'[' || c == b'{') {
            self.i += 1;
            return self.err("Exceeds depth limit for parsing");
        }
        match c {
            b'{' => {
                self.i += 1;
                self.ws();
                if self.s.get(self.i) == Some(&b'}') {
                    self.i += 1;
                    return Ok(J::Obj(self.alloc_obj()));
                }
                let mut rc = self.alloc_obj();
                let v = Rc::get_mut(&mut rc).unwrap();
                loop {
                    self.ws();
                    if self.s.get(self.i) != Some(&b'"') {
                        return self.err("Object keys must be strings");
                    }
                    let k = self.key()?;
                    self.ws();
                    if self.s.get(self.i) != Some(&b':') {
                        return self.err("Objects must consist of key:value pairs");
                    }
                    self.i += 1;
                    // jq's parser stack holds the object and then its pending key: 2 slots
                    let val = self.value(depth + 2)?;
                    // a repeated key keeps its first position and takes the last value (like jq)
                    v.insert(k, val);
                    self.ws();
                    match self.s.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b'}') => {
                            self.i += 1;
                            return Ok(J::Obj(rc));
                        }
                        None => return self.err("Unfinished JSON term at EOF"),
                        _ => return self.err("Expected separator between values"),
                    }
                }
            }
            b'[' => {
                self.i += 1;
                let mut v = vec![];
                self.ws();
                if self.s.get(self.i) == Some(&b']') {
                    self.i += 1;
                    return Ok(J::Arr(Rc::new(v)));
                }
                loop {
                    v.push(self.value(depth + 1)?);
                    self.ws();
                    match self.s.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b']') => {
                            self.i += 1;
                            return Ok(J::Arr(Rc::new(v)));
                        }
                        None => return self.err("Unfinished JSON term at EOF"),
                        _ => return self.err("Expected separator between values"),
                    }
                }
            }
            b'"' => Ok(J::Str(self.string()?)),
            b't' if self.s[self.i..].starts_with(b"true") && self.is_token_end(self.i + 4) => {
                self.i += 4;
                Ok(J::Bool(true))
            }
            b'f' if self.s[self.i..].starts_with(b"false") && self.is_token_end(self.i + 5) => {
                self.i += 5;
                Ok(J::Bool(false))
            }
            b'n' if self.s[self.i..].starts_with(b"null") && self.is_token_end(self.i + 4) => {
                self.i += 4;
                Ok(J::Null)
            }
            b'-' | b'0'..=b'9' => self.number(),
            _ => self.err("Invalid literal"),
        }
    }
    fn is_token_end(&self, pos: usize) -> bool {
        match self.s.get(pos) {
            None => true,
            Some(&b) => matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b',' | b']' | b'}' | b':' | b'"' | b'[' | b'{'),
        }
    }
    fn number(&mut self) -> Result<J, String> {
        let st = self.i;
        let s = self.s;
        let mut i = self.i;
        let neg = s.get(i) == Some(&b'-');
        if neg {
            i += 1;
        }
        let d0 = i;
        let mut acc: i64 = 0;
        while i < s.len() {
            let d = s[i].wrapping_sub(b'0');
            if d > 9 {
                break;
            }
            if i - d0 < 15 {
                acc = acc * 10 + d as i64;
            }
            i += 1;
        }
        if i == d0 {
            return self.err("Invalid numeric literal");
        }
        let next = s.get(i).copied();
        if next != Some(b'.') && !matches!(next, Some(b'e' | b'E')) {
            if !self.is_token_end(i) {
                return self.err("Invalid numeric literal");
            }
            let ndig = i - d0;
            // Short canonical JSON integer (|n| < 10^15 < 2^53, no leading zero):
            // exact in f64, prints and compares identically with `lit = None` (zero heap alloc).
            if ndig <= 15 && (ndig == 1 || s[d0] != b'0') {
                self.i = i;
                let v = if neg { -(acc as f64) } else { acc as f64 };
                return Ok(J::Num(v, None));
            }
            self.i = i;
            let text = std::str::from_utf8(&s[st..i]).unwrap();
            let v: f64 = text.parse().unwrap_or(f64::NAN);
            return Ok(J::Num(v, Some(canonical_literal(text).into())));
        }
        if next == Some(b'.') {
            i += 1;
            let f0 = i;
            while i < s.len() && s[i].is_ascii_digit() {
                i += 1;
            }
            if i == f0 {
                return self.err("Invalid numeric literal");
            }
        }
        if matches!(s.get(i), Some(b'e' | b'E')) {
            i += 1;
            if matches!(s.get(i), Some(b'+' | b'-')) {
                i += 1;
            }
            let e0 = i;
            while i < s.len() && s[i].is_ascii_digit() {
                i += 1;
            }
            if i == e0 {
                return self.err("Invalid numeric literal");
            }
        }
        if !self.is_token_end(i) {
            return self.err("Invalid numeric literal");
        }
        self.i = i;
        let text = std::str::from_utf8(&s[st..i]).unwrap();
        let v: f64 = text.parse().unwrap_or(f64::NAN);
        Ok(J::Num(v, Some(canonical_literal(text).into())))
    }
    fn hex4(&mut self) -> Result<u32, String> {
        let h = self.s.get(self.i..self.i + 4).ok_or("Invalid escape")?;
        let t = std::str::from_utf8(h).map_err(|_| "Invalid escape")?;
        let v = u32::from_str_radix(t, 16).map_err(|_| "Invalid escape")?;
        self.i += 4;
        Ok(v)
    }
    fn key(&mut self) -> Result<Rc<str>, String> {
        let s = self.s;
        let start = self.i + 1;
        let mut j = start;
        while j < s.len() {
            let b = s[j];
            if b == b'"' {
                let raw = &s[start..j];
                let slot = str_cache_slot(raw, 63);
                if let Some(ref cached) = self.key_cache[slot] {
                    if cached.as_bytes() == raw {
                        self.i = j + 1;
                        return Ok(Rc::clone(cached));
                    }
                }
                let kstr_opt = if self.valid_utf8 {
                    // Sound: `self.s` passed `from_utf8` in `Parser::new`, and both `start - 1`
                    // and `j` are ASCII `b'"'` (guaranteed UTF-8 char boundaries).
                    Some(unsafe { std::str::from_utf8_unchecked(raw) })
                } else {
                    std::str::from_utf8(raw).ok()
                };
                if let Some(kstr) = kstr_opt {
                    self.i = j + 1;
                    let rc = if let Some((existing, _)) = self.keys.get_key_value(kstr) {
                        Rc::clone(existing)
                    } else {
                        let rc: Rc<str> = Rc::from(kstr);
                        if self.keys.len() < 2048 {
                            self.keys.insert(Rc::clone(&rc), ());
                        }
                        rc
                    };
                    self.key_cache[slot] = Some(Rc::clone(&rc));
                    return Ok(rc);
                }
                break;
            }
            if b == b'\\' || b < 0x20 {
                break;
            }
            j += 1;
        }
        let rc = self.string()?;
        if let Some((existing, _)) = self.keys.get_key_value(&rc) {
            return Ok(Rc::clone(existing));
        }
        if self.keys.len() < 2048 {
            self.keys.insert(Rc::clone(&rc), ());
        }
        Ok(rc)
    }
    fn string(&mut self) -> Result<Rc<str>, String> {
        let s = self.s;
        let start = self.i + 1; // after opening quote
        let mut j = start;
        while j < s.len() {
            let b = s[j];
            if b == b'"' {
                self.i = j + 1;
                let raw = &s[start..j];
                if raw.len() <= 24 {
                    let slot = str_cache_slot(raw, 255);
                    if let Some(ref cached) = self.val_cache[slot] {
                        if cached.as_bytes() == raw {
                            return Ok(Rc::clone(cached));
                        }
                    }
                    let t_opt = if self.valid_utf8 {
                        Some(unsafe { std::str::from_utf8_unchecked(raw) })
                    } else {
                        std::str::from_utf8(raw).ok()
                    };
                    if let Some(t) = t_opt {
                        let rc: Rc<str> = Rc::from(t);
                        self.val_cache[slot] = Some(Rc::clone(&rc));
                        return Ok(rc);
                    }
                }
                if self.valid_utf8 {
                    return Ok(Rc::from(unsafe { std::str::from_utf8_unchecked(raw) }));
                }
                return Ok(match std::str::from_utf8(raw) {
                    Ok(t) => Rc::from(t),
                    Err(_) => String::from_utf8_lossy(raw).into(),
                });
            }
            if b == b'\\' || b < 0x20 {
                break;
            }
            j += 1;
        }
        self.i = j;
        let mut out: Vec<u8> = Vec::with_capacity((j - start) + 16);
        out.extend_from_slice(&s[start..j]);
        loop {
            let Some(&c) = self.s.get(self.i) else { return self.err("Unfinished string at EOF") };
            self.i += 1;
            match c {
                b'"' => break,
                b'\\' => {
                    let Some(&e) = self.s.get(self.i) else { return self.err("Unfinished string at EOF") };
                    self.i += 1;
                    match e {
                        b'"' => out.push(b'"'),
                        b'\\' => out.push(b'\\'),
                        b'/' => out.push(b'/'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'u' => {
                            let mut cp = self.hex4()?;
                            if (0xD800..0xDC00).contains(&cp) {
                                if self.s.get(self.i..self.i + 2) != Some(b"\\u") {
                                    return self.err("Invalid \\uXXXX\\uXXXX surrogate pair escape");
                                }
                                self.i += 2;
                                let lo = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&lo) {
                                    return self.err("Invalid \\uXXXX\\uXXXX surrogate pair escape");
                                }
                                cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                            } else if (0xDC00..0xE000).contains(&cp) {
                                return self.err("Invalid \\uXXXX\\uXXXX surrogate pair escape");
                            }
                            let ch = char::from_u32(cp).unwrap_or('\u{FFFD}');
                            let mut b = [0u8; 4];
                            out.extend_from_slice(ch.encode_utf8(&mut b).as_bytes());
                        }
                        _ => return self.err("Invalid escape"),
                    }
                }
                c if c < 0x20 => return self.err("Invalid string: control characters from U+0000 through U+001F must be escaped"),
                _ => out.push(c),
            }
        }
        Ok(String::from_utf8_lossy(&out).into())
    }
}

/// decNumber's to-scientific-string for a JSON number literal (what jq 1.7 prints for numbers
/// it read and did not change): `1.50` -> `1.50`, `1e2` -> `1E+2`, `12e-1` -> `1.2`.
fn canonical_literal(t: &str) -> String {
    let (neg, t) = match t.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, t),
    };
    let (mant, exp) = match t.find(['e', 'E']) {
        Some(p) => (&t[..p], t[p + 1..].parse::<i64>().unwrap_or(0)),
        None => (t, 0),
    };
    let (ip, fp) = match mant.find('.') {
        Some(p) => (&mant[..p], &mant[p + 1..]),
        None => (mant, ""),
    };
    let mut c: String = format!("{}{}", ip, fp).trim_start_matches('0').to_string();
    if c.is_empty() {
        c.push('0');
    }
    let e = exp - fp.len() as i64;
    let adj = e + c.len() as i64 - 1;
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    if e <= 0 && adj >= -6 {
        if e == 0 {
            out.push_str(&c);
        } else {
            let p = c.len() as i64 + e;
            if p > 0 {
                out.push_str(&c[..p as usize]);
                out.push('.');
                out.push_str(&c[p as usize..]);
            } else {
                out.push_str("0.");
                for _ in 0..(-p) {
                    out.push('0');
                }
                out.push_str(&c);
            }
        }
    } else {
        out.push_str(&c[..1]);
        if c.len() > 1 {
            out.push('.');
            out.push_str(&c[1..]);
        }
        out.push('E');
        out.push(if adj >= 0 { '+' } else { '-' });
        out.push_str(&adj.unsigned_abs().to_string());
    }
    out
}

/// jq 1.7's format for a computed number (jvp_dtoa_fmt: shortest digits, exponent form when the
/// decimal point is far away, exponent with at least two digits).
fn fmt_num(x: f64) -> String {
    if x.is_nan() {
        return "null".into();
    }
    let x = if x.is_infinite() { f64::MAX.copysign(x) } else { x };
    if x == 0.0 {
        return if x.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    if x.fract() == 0.0 && x.abs() < 9_007_199_254_740_992.0 {
        return (x as i64).to_string();
    }
    let s = format!("{:e}", x.abs()); // shortest round-trip: "1.5e16"
    let (m, e) = s.split_once('e').unwrap();
    let digits: String = m.chars().filter(|c| *c != '.').collect();
    let e: i64 = e.parse().unwrap();
    let nd = digits.len() as i64;
    let decpt = e + 1;
    let mut out = String::new();
    if x < 0.0 {
        out.push('-');
    }
    if decpt <= -4 || decpt > nd + 15 {
        out.push_str(&digits[..1]);
        if nd > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('e');
        let ex = decpt - 1;
        out.push(if ex < 0 { '-' } else { '+' });
        use std::fmt::Write as _;
        let _ = write!(out, "{:02}", ex.unsigned_abs());
    } else if decpt <= 0 {
        out.push_str("0.");
        for _ in 0..(-decpt) {
            out.push('0');
        }
        out.push_str(&digits);
    } else if decpt >= nd {
        out.push_str(&digits);
        for _ in 0..(decpt - nd) {
            out.push('0');
        }
    } else {
        out.push_str(&digits[..decpt as usize]);
        out.push('.');
        out.push_str(&digits[decpt as usize..]);
    }
    out
}

// ------------------------------------------------------------------ output

const JSON_ESC_LUT: [u8; 256] = {
    let mut t = [0u8; 256];
    let mut i = 0;
    while i < 0x20 {
        t[i] = 1;
        i += 1;
    }
    t[b'"' as usize] = 1;
    t[b'\\' as usize] = 1;
    t[0x7f] = 1;
    t
};

fn put_str(out: &mut String, s: &str) {
    out.push('"');
    let bytes = s.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if JSON_ESC_LUT[b as usize] != 0 {
            if i > start {
                out.push_str(&s[start..i]);
            }
            match b {
                b'"' => out.push_str("\\\""),
                b'\\' => out.push_str("\\\\"),
                b'\n' => out.push_str("\\n"),
                b'\t' => out.push_str("\\t"),
                b'\r' => out.push_str("\\r"),
                0x08 => out.push_str("\\b"),
                0x0c => out.push_str("\\f"),
                _ => {
                    use std::fmt::Write as _;
                    let _ = write!(out, "\\u{:04x}", b);
                }
            }
            start = i + 1;
        }
        i += 1;
    }
    if start < bytes.len() {
        out.push_str(&s[start..]);
    }
    out.push('"');
}

#[inline]
fn push_i64_fast(out: &mut String, n: i64) {
    if n == 0 {
        out.push('0');
        return;
    }
    let mut buf = [0u8; 24];
    let mut i = buf.len();
    let neg = n < 0;
    let mut u = if neg { n.wrapping_neg() as u64 } else { n as u64 };
    while u > 0 {
        i -= 1;
        buf[i] = b'0' + (u % 10) as u8;
        u /= 10;
    }
    if neg {
        i -= 1;
        buf[i] = b'-';
    }
    if let Ok(s) = std::str::from_utf8(&buf[i..]) {
        out.push_str(s);
    }
}

fn dump(out: &mut String, v: &J, indent: Option<usize>, level: usize, sort_keys: bool) {
    if level > MAX_PRINT_DEPTH {
        out.push_str("<skipped: too deep>");
        return;
    }
    match v {
        J::Null => out.push_str("null"),
        J::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        J::Num(x, lit) => match lit {
            Some(l) if !x.is_nan() => out.push_str(l),
            _ if x.is_finite() && x.fract() == 0.0 && x.abs() < 9_007_199_254_740_992.0 => {
                if *x == 0.0 {
                    out.push_str(if x.is_sign_negative() { "-0" } else { "0" });
                } else {
                    push_i64_fast(out, *x as i64);
                }
            }
            _ => out.push_str(&fmt_num(*x)),
        },
        J::Str(s) => put_str(out, s),
        J::Arr(a) => {
            if a.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline(out, indent, level + 1);
                dump(out, x, indent, level + 1, sort_keys);
            }
            newline(out, indent, level);
            out.push(']');
        }
        J::Obj(o) => dump_obj(out, o, indent, level, sort_keys),
    }
}

fn dump_obj(out: &mut String, o: &JObj, indent: Option<usize>, level: usize, sort_keys: bool) {
    if o.is_empty() {
        out.push_str("{}");
        return;
    }
    out.push('{');
    if sort_keys && o.len() > 1 {
        let sl = o.as_slice();
        let mut order: Vec<usize> = (0..sl.len()).collect();
        order.sort_by(|&a, &b| sl[a].0.as_bytes().cmp(sl[b].0.as_bytes()));
        for (i, idx) in order.into_iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            newline(out, indent, level + 1);
            let (k, x) = &sl[idx];
            put_str(out, k);
            out.push(':');
            if indent.is_some() {
                out.push(' ');
            }
            dump(out, x, indent, level + 1, sort_keys);
        }
    } else {
        for (i, (k, x)) in o.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            newline(out, indent, level + 1);
            put_str(out, k);
            out.push(':');
            if indent.is_some() {
                out.push(' ');
            }
            dump(out, x, indent, level + 1, sort_keys);
        }
    }
    newline(out, indent, level);
    out.push('}');
}

fn newline(out: &mut String, indent: Option<usize>, level: usize) {
    const SPACES: &str = "                                                                ";
    if let Some(n) = indent {
        if n == 2 && level == 1 {
            out.push_str("\n  ");
            return;
        }
        out.push('\n');
        let mut rem = n * level;
        while rem > 0 {
            let take = rem.min(SPACES.len());
            out.push_str(&SPACES[..take]);
            rem -= take;
        }
    }
}

// ------------------------------------------------------------------ filter language

#[derive(Debug, Clone)]
enum F {
    Identity,
    /// `.a`, `."a"`, `.["a"]`, `.[n]`: (target, key expression, optional `?`)
    Index(Box<F>, Box<F>, bool),
    Iterate(Box<F>, bool),
    Try(Box<F>),
    Lit(J),
    Var(String),
    Pipe(Box<F>, Box<F>),
    /// `a, b, c`: kept flat, so a long list neither recurses when run nor when dropped
    Comma(Vec<F>),
    Bin(&'static str, Box<F>, Box<F>),
    And(Box<F>, Box<F>),
    Or(Box<F>, Box<F>),
    Alt(Box<F>, Box<F>),
    Neg(Box<F>),
    Collect(Option<Box<F>>),
    /// `{k: v, ...}`: key expression and value expression
    Object(Vec<(F, F)>),
    Call(&'static str, Vec<F>),
    /// `lhs |= f`, `lhs = rhs`, `lhs += rhs` (and `-= *= /= %= //=`): operator, paths, value
    Update(&'static str, Box<F>, Box<F>),
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Dot,
    Field(String),
    Num(f64, String),
    Str(String),
    Ident(String),
    Var(String),
    Op(&'static str),
}

impl std::fmt::Display for Tok {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Tok::Dot => f.write_str("'.'"),
            Tok::Field(s) => write!(f, "'.{}'", s),
            Tok::Num(_, raw) => write!(f, "'{}'", raw),
            Tok::Str(s) => write!(f, "\"{}\"", s),
            Tok::Ident(s) => write!(f, "'{}'", s),
            Tok::Var(s) => write!(f, "'${}'", s),
            Tok::Op(o) => write!(f, "'{}'", o),
        }
    }
}

#[cold]
#[inline(never)]
fn unsupported_err(what: &str) -> String {
    format!("unsupported: {}", what)
}

#[cold]
#[inline(never)]
fn unsupported_tok(what: &str) -> String {
    format!("unsupported: `{}`", what)
}

fn unsupported<T>(what: &str) -> Result<T, String> {
    Err(unsupported_err(what))
}

fn lex(src: &str) -> Result<Vec<Tok>, String> {
    let cs: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut out = vec![];
    while i < cs.len() {
        let c = cs[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '#' {
            while i < cs.len() && cs[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '.' {
            if i + 1 < cs.len() && cs[i + 1] == '.' {
                return unsupported("`..`");
            }
            if i + 1 < cs.len() && (cs[i + 1].is_alphabetic() || cs[i + 1] == '_') {
                let mut j = i + 1;
                while j < cs.len() && (cs[j].is_alphanumeric() || cs[j] == '_') {
                    j += 1;
                }
                out.push(Tok::Field(cs[i + 1..j].iter().collect()));
                i = j;
                continue;
            }
            if i + 1 < cs.len() && cs[i + 1].is_ascii_digit() {
                // `.5` number
            } else {
                out.push(Tok::Dot);
                i += 1;
                continue;
            }
        }
        if c.is_ascii_digit() || c == '.' {
            let mut j = i;
            while j < cs.len() && (cs[j].is_ascii_digit() || cs[j] == '.') {
                j += 1;
            }
            if j < cs.len() && (cs[j] == 'e' || cs[j] == 'E') {
                let mut k = j + 1;
                if k < cs.len() && (cs[k] == '+' || cs[k] == '-') {
                    k += 1;
                }
                if k < cs.len() && cs[k].is_ascii_digit() {
                    j = k;
                    while j < cs.len() && cs[j].is_ascii_digit() {
                        j += 1;
                    }
                }
            }
            let t: String = cs[i..j].iter().collect();
            let v: f64 = t.parse().map_err(|_| format!("syntax error: bad number {}", t))?;
            out.push(Tok::Num(v, t));
            i = j;
            continue;
        }
        if c == '"' {
            let mut j = i + 1;
            let mut s = String::new();
            loop {
                if j >= cs.len() {
                    return Err("syntax error: unterminated string".into());
                }
                let d = cs[j];
                if d == '"' {
                    j += 1;
                    break;
                }
                if d == '\\' {
                    j += 1;
                    let e = *cs.get(j).ok_or("syntax error: unterminated string")?;
                    match e {
                        '"' => s.push('"'),
                        '\\' => s.push('\\'),
                        '/' => s.push('/'),
                        'b' => s.push('\u{8}'),
                        'f' => s.push('\u{c}'),
                        'n' => s.push('\n'),
                        'r' => s.push('\r'),
                        't' => s.push('\t'),
                        'u' => {
                            let h: String = cs.get(j + 1..j + 5).ok_or("syntax error: bad \\u escape")?.iter().collect();
                            let cp = u32::from_str_radix(&h, 16).map_err(|_| "syntax error: bad \\u escape")?;
                            s.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                            j += 4;
                        }
                        '(' => return unsupported("string interpolation"),
                        _ => return Err(format!("syntax error: invalid escape \\{}", e)),
                    }
                    j += 1;
                    continue;
                }
                s.push(d);
                j += 1;
            }
            out.push(Tok::Str(s));
            i = j;
            continue;
        }
        if c == '$' {
            let mut j = i + 1;
            while j < cs.len() && (cs[j].is_alphanumeric() || cs[j] == '_') {
                j += 1;
            }
            if j == i + 1 {
                return Err("syntax error: `$` without a name".into());
            }
            out.push(Tok::Var(cs[i + 1..j].iter().collect()));
            i = j;
            continue;
        }
        if c.is_alphabetic() || c == '_' {
            let mut j = i;
            while j < cs.len() && (cs[j].is_alphanumeric() || cs[j] == '_') {
                j += 1;
            }
            if j < cs.len() && cs[j] == ':' && j + 1 < cs.len() && cs[j + 1] == ':' {
                return unsupported("module syntax");
            }
            out.push(Tok::Ident(cs[i..j].iter().collect()));
            i = j;
            continue;
        }
        const OPS: &[&str] = &["//=", "|=", "+=", "-=", "*=", "/=", "%=", "==", "!=", "<=", ">=", "//", "?//", "|", ",", "(", ")", "[", "]", "{", "}", ":", "?", "<", ">", "+", "-", "*", "/", "%", "=", ";", "@"];
        let rest: String = cs[i..(i + 3).min(cs.len())].iter().collect();
        match OPS.iter().find(|o| rest.starts_with(**o)) {
            Some(o) => {
                if matches!(*o, ";" | "@" | "?//") {
                    return Err(unsupported_tok(o));
                }
                out.push(Tok::Op(o));
                i += o.chars().count();
            }
            None => return Err(format!("syntax error: unexpected character '{}'", c)),
        }
    }
    Ok(out)
}

struct P {
    t: Vec<Tok>,
    i: usize,
    /// how many terms (parentheses, arrays, objects ...) are open around the current one
    depth: usize,
}

impl P {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i)
    }
    fn is_op(&self, o: &str) -> bool {
        matches!(self.peek(), Some(Tok::Op(x)) if *x == o)
    }
    fn is_ident(&self, o: &str) -> bool {
        matches!(self.peek(), Some(Tok::Ident(x)) if x == o)
    }
    fn expect(&mut self, o: &str) -> Result<(), String> {
        if self.is_op(o) {
            self.i += 1;
            Ok(())
        } else {
            Err(format!("syntax error: expected `{}`", o))
        }
    }
    fn pipe(&mut self) -> Result<F, String> {
        // `a | b | c ...` is read in a loop (a long chain must not recurse while parsing)
        let mut parts = vec![];
        loop {
            if self.is_ident("def") || self.is_ident("reduce") || self.is_ident("foreach") || self.is_ident("if") || self.is_ident("try") || self.is_ident("label") || self.is_ident("import") || self.is_ident("include") {
                if let Some(Tok::Ident(x)) = self.peek() {
                    return Err(unsupported_tok(x));
                }
            }
            let l = self.comma()?;
            if self.is_ident("as") {
                return unsupported("`as` bindings");
            }
            parts.push(l);
            if self.is_op("|") {
                self.i += 1;
                continue;
            }
            break;
        }
        let mut f = parts.pop().expect("one part");
        while let Some(l) = parts.pop() {
            f = F::Pipe(Box::new(l), Box::new(f));
        }
        Ok(f)
    }
    fn comma(&mut self) -> Result<F, String> {
        let l = self.alt()?;
        if !self.is_op(",") {
            return Ok(l);
        }
        let mut items = vec![l];
        while self.is_op(",") {
            self.i += 1;
            items.push(self.alt()?);
        }
        Ok(F::Comma(items))
    }
    fn alt(&mut self) -> Result<F, String> {
        // right-associative, read in a loop (a long `a // b // c ...` must not recurse)
        let mut parts = vec![self.assign()?];
        while self.is_op("//") {
            self.i += 1;
            parts.push(self.assign()?);
        }
        let mut f = parts.pop().expect("one part");
        while let Some(l) = parts.pop() {
            f = F::Alt(Box::new(l), Box::new(f));
        }
        Ok(f)
    }
    /// jq's update-assignment operators: tighter than `//`, looser than `or`, not chained.
    fn assign(&mut self) -> Result<F, String> {
        let l = self.or()?;
        for o in ["|=", "=", "+=", "-=", "*=", "/=", "%=", "//="] {
            if self.is_op(o) {
                self.i += 1;
                let r = self.or()?;
                if ["|=", "=", "+=", "-=", "*=", "/=", "%=", "//="].iter().any(|x| self.is_op(x)) {
                    return Err("syntax error: assignment operators do not chain".into());
                }
                return Ok(F::Update(o_static(o), Box::new(l), Box::new(r)));
            }
        }
        Ok(l)
    }
    fn or(&mut self) -> Result<F, String> {
        let mut l = self.and()?;
        while self.is_ident("or") {
            self.i += 1;
            let r = self.and()?;
            l = F::Or(Box::new(l), Box::new(r));
        }
        Ok(l)
    }
    fn and(&mut self) -> Result<F, String> {
        let mut l = self.cmp()?;
        while self.is_ident("and") {
            self.i += 1;
            let r = self.cmp()?;
            l = F::And(Box::new(l), Box::new(r));
        }
        Ok(l)
    }
    fn cmp(&mut self) -> Result<F, String> {
        let l = self.add()?;
        for o in ["==", "!=", "<=", ">=", "<", ">"] {
            if self.is_op(o) {
                self.i += 1;
                let r = self.add()?;
                if ["==", "!=", "<=", ">=", "<", ">"].iter().any(|x| self.is_op(x)) {
                    return Err("syntax error: comparison operators do not chain".into());
                }
                return Ok(F::Bin(o_static(o), Box::new(l), Box::new(r)));
            }
        }
        Ok(l)
    }
    fn add(&mut self) -> Result<F, String> {
        let mut l = self.mul()?;
        loop {
            let o = if self.is_op("+") {
                "+"
            } else if self.is_op("-") {
                "-"
            } else {
                break;
            };
            self.i += 1;
            let r = self.mul()?;
            l = F::Bin(o, Box::new(l), Box::new(r));
        }
        Ok(l)
    }
    fn mul(&mut self) -> Result<F, String> {
        let mut l = self.unary()?;
        loop {
            let o = if self.is_op("*") {
                "*"
            } else if self.is_op("/") {
                "/"
            } else if self.is_op("%") {
                "%"
            } else {
                break;
            };
            self.i += 1;
            let r = self.unary()?;
            l = F::Bin(o, Box::new(l), Box::new(r));
        }
        Ok(l)
    }
    fn unary(&mut self) -> Result<F, String> {
        if self.is_op("-") {
            self.i += 1;
            let e = self.postfix()?;
            return Ok(F::Neg(Box::new(e)));
        }
        self.postfix()
    }
    fn postfix(&mut self) -> Result<F, String> {
        let mut e = self.term()?;
        // `?` immediately after a postfix step (`.a?`, `.[0]?`, `[]?`) suppresses only that step's
        // indexing/iteration error, never errors from an earlier target (e.g. `.a[]?` on `5` fails on `.a`).
        let mut step_opt = matches!(e, F::Index(_, _, false));
        loop {
            match self.peek() {
                Some(Tok::Field(name)) => {
                    let k = F::Lit(J::Str(name.as_str().into()));
                    self.i += 1;
                    e = F::Index(Box::new(e), Box::new(k), false);
                    step_opt = true;
                }
                Some(Tok::Dot) if matches!(self.t.get(self.i + 1), Some(Tok::Str(_)) | Some(Tok::Op("["))) => {
                    self.i += 1;
                    if let Some(Tok::Str(s)) = self.peek().cloned() {
                        self.i += 1;
                        e = F::Index(Box::new(e), Box::new(F::Lit(J::Str(s.into()))), false);
                        step_opt = true;
                    }
                }
                Some(Tok::Op("[")) => {
                    self.i += 1;
                    if self.is_op("]") {
                        self.i += 1;
                        e = F::Iterate(Box::new(e), false);
                    } else {
                        let k = self.pipe()?;
                        if self.is_op(":") {
                            return unsupported("slices `[a:b]`");
                        }
                        self.expect("]")?;
                        e = F::Index(Box::new(e), Box::new(k), false);
                    }
                    step_opt = true;
                }
                Some(Tok::Op("?")) => {
                    self.i += 1;
                    if step_opt {
                        match &mut e {
                            F::Index(_, _, opt) | F::Iterate(_, opt) => *opt = true,
                            _ => e = F::Try(Box::new(e)),
                        }
                    } else {
                        e = F::Try(Box::new(e));
                    }
                    step_opt = false;
                }
                _ => break,
            }
        }
        Ok(e)
    }
    fn term(&mut self) -> Result<F, String> {
        if self.depth >= MAX_FILTER_DEPTH {
            return Err(format!("syntax error: filter nested too deeply (more than {} levels)", MAX_FILTER_DEPTH));
        }
        self.depth += 1;
        let r = self.term_inner();
        self.depth -= 1;
        r
    }
    fn term_inner(&mut self) -> Result<F, String> {
        let Some(t) = self.peek().cloned() else { return Err("syntax error: unexpected end of filter".into()) };
        self.i += 1;
        Ok(match t {
            Tok::Dot => {
                // `.` followed directly by a string: `."a"`
                if let Some(Tok::Str(s)) = self.peek().cloned() {
                    self.i += 1;
                    F::Index(Box::new(F::Identity), Box::new(F::Lit(J::Str(s.into()))), false)
                } else {
                    F::Identity
                }
            }
            Tok::Field(name) => F::Index(Box::new(F::Identity), Box::new(F::Lit(J::Str(name.into()))), false),
            Tok::Num(v, raw) => F::Lit(J::Num(v, Some(canonical_literal(&raw).into()))),
            Tok::Str(s) => F::Lit(J::Str(s.into())),
            Tok::Var(v) => F::Var(v),
            Tok::Op("(") => {
                let e = self.pipe()?;
                self.expect(")")?;
                e
            }
            Tok::Op("[") => {
                if self.is_op("]") {
                    self.i += 1;
                    F::Collect(None)
                } else {
                    let e = self.pipe()?;
                    self.expect("]")?;
                    F::Collect(Some(Box::new(e)))
                }
            }
            Tok::Op("{") => {
                let mut items = vec![];
                if !self.is_op("}") {
                    loop {
                        let (k, short) = match self.peek().cloned() {
                            Some(Tok::Ident(n)) => {
                                self.i += 1;
                                (F::Lit(J::Str(n.into())), true)
                            }
                            Some(Tok::Str(s)) => {
                                self.i += 1;
                                (F::Lit(J::Str(s.into())), true)
                            }
                            Some(Tok::Var(v)) => {
                                self.i += 1;
                                if self.is_op(":") {
                                    return unsupported("`$name: value` object keys");
                                }
                                items.push((F::Lit(J::Str(v.as_str().into())), F::Var(v)));
                                if self.is_op(",") {
                                    self.i += 1;
                                    continue;
                                }
                                break;
                            }
                            Some(Tok::Op("(")) => {
                                self.i += 1;
                                let e = self.pipe()?;
                                self.expect(")")?;
                                (e, false)
                            }
                            _ => return unsupported("this object key"),
                        };
                        let v = if self.is_op(":") {
                            self.i += 1;
                            self.objval()?
                        } else if short {
                            // `{a}` = `{a: .a}`
                            F::Index(Box::new(F::Identity), Box::new(k.clone()), false)
                        } else {
                            return Err("syntax error: expected `:`".into());
                        };
                        items.push((k, v));
                        if self.is_op(",") {
                            self.i += 1;
                            continue;
                        }
                        break;
                    }
                }
                self.expect("}")?;
                F::Object(items)
            }
            Tok::Ident(name) => match name.as_str() {
                "true" => F::Lit(J::Bool(true)),
                "false" => F::Lit(J::Bool(false)),
                "null" => F::Lit(J::Null),
                "keys" | "keys_unsorted" | "length" | "not" | "empty" | "type" | "add" | "to_entries" | "from_entries"
                | "sort" | "unique" | "reverse" | "min" | "max" | "first" | "last"
                | "ascii_downcase" | "ascii_upcase" | "tonumber" | "values" => {
                    if self.is_op("(") {
                        return Err(format!("unsupported: `{}` with arguments", name));
                    }
                    F::Call(o_static(&name), vec![])
                }
                "flatten" | "any" | "all" => {
                    if self.is_op("(") {
                        self.i += 1;
                        let a = self.pipe()?;
                        if self.is_op(";") {
                            return unsupported("extra arguments");
                        }
                        self.expect(")")?;
                        F::Call(o_static(&name), vec![a])
                    } else {
                        F::Call(o_static(&name), vec![])
                    }
                }
                "select" | "map" | "has" | "with_entries"
                | "sort_by" | "group_by" | "unique_by" | "min_by" | "max_by"
                | "startswith" | "endswith" | "ltrimstr" | "rtrimstr"
                | "split" | "join" | "contains" | "inside" | "nth" => {
                    self.expect("(")?;
                    let a = self.pipe()?;
                    if self.is_op(";") {
                        return unsupported("extra arguments");
                    }
                    self.expect(")")?;
                    F::Call(o_static(&name), vec![a])
                }
                other => return Err(unsupported_tok(other)),
            },
            Tok::Op(o) => return Err(format!("syntax error: unexpected `{}`", o)),
        })
    }
    /// An object value: like jq, `{a: 1, b: 2}` stops at `,`, so values are "alt" expressions
    /// (pipes need parentheses).
    fn objval(&mut self) -> Result<F, String> {
        let mut parts = vec![self.alt()?];
        while self.is_op("|") {
            self.i += 1;
            parts.push(self.alt()?);
        }
        let mut f = parts.pop().expect("one part");
        while let Some(l) = parts.pop() {
            f = F::Pipe(Box::new(l), Box::new(f));
        }
        Ok(f)
    }
}

fn o_static(s: &str) -> &'static str {
    const ALL: &[&str] = &[
        "|=", "=", "+=", "-=", "*=", "/=", "%=", "//=", "==", "!=", "<=", ">=", "<", ">",
        "keys", "keys_unsorted", "length", "not", "empty", "type", "add", "select", "map", "has",
        "to_entries", "from_entries", "with_entries",
        "sort", "sort_by", "group_by", "unique", "unique_by", "reverse", "min", "max", "min_by", "max_by",
        "flatten", "any", "all", "first", "last", "nth", "values",
        "ascii_downcase", "ascii_upcase", "tonumber",
        "startswith", "endswith", "ltrimstr", "rtrimstr", "split", "join", "contains", "inside",
    ];
    ALL.iter().find(|x| **x == s).copied().unwrap_or("?")
}

fn compile(src: &str) -> Result<F, String> {
    let toks = lex(src)?;
    if toks.len() > MAX_FILTER_TOKENS {
        return Err(format!("syntax error: filter too long (more than {} tokens)", MAX_FILTER_TOKENS));
    }
    if toks.is_empty() {
        return Ok(F::Identity);
    }
    let mut p = P { t: toks, i: 0, depth: 0 };
    let f = p.pipe()?;
    if p.i < p.t.len() {
        return Err(format!("syntax error: unexpected {}", p.t[p.i]));
    }
    Ok(f)
}

// ------------------------------------------------------------------ evaluation

struct Env {
    vars: Vec<(String, J)>,
    env_vars: Option<Rc<Vec<(String, String)>>>,
}

fn index(v: &J, k: &J) -> Result<J, String> {
    match (v, k) {
        (J::Obj(_), J::Str(s)) => Ok(v.get(s).cloned().unwrap_or(J::Null)),
        (J::Null, J::Str(_)) | (J::Null, J::Num(..)) | (J::Null, J::Null) => Ok(J::Null),
        (J::Arr(a), J::Num(n, _)) => {
            if n.is_nan() {
                return Ok(J::Null);
            }
            let n = n.floor();
            let i = if n < 0.0 { a.len() as f64 + n } else { n };
            if i < 0.0 || i >= a.len() as f64 {
                Ok(J::Null)
            } else {
                Ok(a[i as usize].clone())
            }
        }
        (_, J::Str(s)) => Err(format!("Cannot index {} with string \"{}\"", v.kind(), s)),
        _ => Err(format!("Cannot index {} with {}", v.kind(), k.kind())),
    }
}

fn arith(o: &str, a: &J, b: &J) -> Result<J, String> {
    let bad = |verb: &str| -> Result<J, String> {
        Err(format!("{} ({}) and {} ({}) cannot be {}", a.kind(), short(a), b.kind(), short(b), verb))
    };
    match o {
        "+" => match (a, b) {
            (J::Null, x) | (x, J::Null) => Ok(x.clone()),
            (J::Num(x, _), J::Num(y, _)) => Ok(J::num(x + y)),
            (J::Str(x), J::Str(y)) => {
                let mut s = String::with_capacity(x.len() + y.len());
                s.push_str(x);
                s.push_str(y);
                Ok(J::Str(s.into()))
            }
            (J::Arr(x), J::Arr(y)) => Ok(J::Arr(Rc::new(x.iter().chain(y.iter()).cloned().collect()))),
            (J::Obj(x), J::Obj(y)) => {
                let mut m = (**x).clone();
                for (k, v) in y.iter() {
                    m.insert(k.clone(), v.clone());
                }
                Ok(J::Obj(Rc::new(m)))
            }
            _ => bad("added"),
        },
        "-" => match (a, b) {
            (J::Num(x, _), J::Num(y, _)) => Ok(J::num(x - y)),
            (J::Arr(x), J::Arr(y)) => Ok(J::Arr(Rc::new(x.iter().filter(|e| !y.iter().any(|f| cmp(e, f).is_eq())).cloned().collect()))),
            _ => bad("subtracted"),
        },
        "*" => match (a, b) {
            (J::Num(x, _), J::Num(y, _)) => Ok(J::num(x * y)),
            (J::Str(s), J::Num(n, _)) | (J::Num(n, _), J::Str(s)) => {
                const MAX_STR_MUL_BYTES: usize = 64 * 1024 * 1024;
                if *n <= 0.0 || n.is_nan() {
                    Ok(J::Null)
                } else if !n.is_finite() || *n > MAX_STR_MUL_BYTES as f64 {
                    Err("String repeat result too large".into())
                } else {
                    let k = if *n < 1.0 { 1 } else { *n as usize };
                    if s.len().saturating_mul(k) > MAX_STR_MUL_BYTES {
                        return Err("String repeat result too large".into());
                    }
                    Ok(J::Str(s.repeat(k).into()))
                }
            }
            _ => bad("multiplied"),
        },
        "/" => match (a, b) {
            (J::Num(x, _), J::Num(y, _)) => {
                if *y == 0.0 {
                    return bad("divided because the divisor is zero");
                }
                Ok(J::num(x / y))
            }
            (J::Str(x), J::Str(y)) => {
                let parts: Vec<J> = if x.is_empty() {
                    vec![]
                } else {
                    x.split(&**y).map(|p| J::Str(p.into())).collect()
                };
                Ok(J::Arr(Rc::new(parts)))
            }
            _ => bad("divided"),
        },
        _ => match (a, b) {
            (J::Num(x, _), J::Num(y, _)) => {
                if x.is_nan() || y.is_nan() {
                    return Ok(J::num(f64::NAN));
                }
                let yi = y.trunc();
                if yi == 0.0 {
                    return bad("divided because the divisor is zero");
                }
                let xi = x.trunc();
                let r = if xi.is_finite() && yi.is_finite() && xi.abs() < 1e38 && yi.abs() < 1e38 {
                    ((xi as i128) % (yi as i128)) as f64
                } else {
                    xi % yi
                };
                Ok(J::num(r))
            }
            _ => bad("divided"),
        },
    }
}

/// Short rendering of a value for error messages (jq truncates long ones).
fn short(v: &J) -> String {
    let mut s = String::new();
    dump(&mut s, v, None, 0, false);
    if s.len() > 11 {
        let mut end = 10;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
        s.push_str("...");
    }
    s
}

fn length(v: &J) -> Result<J, String> {
    Ok(match v {
        J::Null => J::num(0.0),
        J::Bool(_) => return Err(format!("boolean ({}) has no length", short(v))),
        J::Num(x, l) => {
            if *x < 0.0 {
                J::num(-x)
            } else {
                J::Num(*x, l.clone())
            }
        }
        J::Str(s) => J::num(s.chars().count() as f64),
        J::Arr(a) => J::num(a.len() as f64),
        J::Obj(o) => J::num(o.len() as f64),
    })
}

/// A runtime error. `pass` counts the `?` / try layers it has to go through untouched: an error
/// raised *after* a `?` in the pipeline (by a later filter) is not that `?`'s business.
struct JE {
    msg: String,
    pass: u32,
}

impl From<String> for JE {
    fn from(msg: String) -> JE {
        JE { msg, pass: 0 }
    }
}

type R = Result<(), JE>;

fn collect(f: &F, v: &J, env: &Env) -> Result<Vec<J>, JE> {
    let mut acc = vec![];
    eval(f, v, env, &mut |x| {
        acc.push(x);
        Ok(())
    })?;
    Ok(acc)
}

thread_local! {
    static ENTRY_KEYS: (Rc<str>, Rc<str>) = (Rc::from("key"), Rc::from("value"));
}

/// jq 1.7: `[keys_unsorted[] as $k | {key: $k, value: .[$k]}]`
fn to_entries(v: &J) -> Result<J, JE> {
    let (kk, kv) = ENTRY_KEYS.with(|p| (Rc::clone(&p.0), Rc::clone(&p.1)));
    let ent = |k: J, val: J| {
        J::Obj(Rc::new(JObj::from_vec(vec![(Rc::clone(&kk), k), (Rc::clone(&kv), val)])))
    };
    match v {
        J::Obj(o) => {
            let mut out = Vec::with_capacity(o.len());
            for (k, x) in o.iter() {
                out.push(ent(J::Str(Rc::clone(k)), x.clone()));
            }
            Ok(J::Arr(Rc::new(out)))
        }
        J::Arr(a) => {
            let mut out = Vec::with_capacity(a.len());
            for (i, x) in a.iter().enumerate() {
                out.push(ent(J::num(i as f64), x.clone()));
            }
            Ok(J::Arr(Rc::new(out)))
        }
        _ => Err(format!("{} ({}) has no keys", v.kind(), short(v)).into()),
    }
}

/// jq 1.7 (checked entry by entry against the real binary): each entry becomes
/// `{(.key // .name // .Name // .Key): .value}`, later keys win; the key must be a string
/// ("Cannot use number (1) as object key"). Unlike jq 1.6, `k`, `K` and a `.v` value are not read.
fn from_entries_slice(items: &[J]) -> Result<J, JE> {
    let mut m = JObj::with_capacity(items.len());
    for x in items {
        let (ks, val): (Rc<str>, J) = match x {
            J::Obj(o) => {
                let mut key_ref: Option<&J> = None;
                for k in ["key", "name", "Name", "Key"] {
                    if let Some(kv) = o.get(k) {
                        key_ref = Some(kv);
                        if kv.truthy() {
                            break;
                        }
                    } else {
                        key_ref = None;
                    }
                }
                let ks = match key_ref {
                    Some(J::Str(s)) => Rc::clone(s),
                    Some(other) => return Err(format!("Cannot use {} ({}) as object key", other.kind(), short(other)).into()),
                    None => return Err("Cannot use null (null) as object key".to_string().into()),
                };
                let val = o.get("value").or_else(|| o.get("Value")).cloned().unwrap_or(J::Null);
                (ks, val)
            }
            J::Null => return Err("Cannot use null (null) as object key".to_string().into()),
            _ => return Err(format!("Cannot index {} with string \"key\"", x.kind()).into()),
        };
        m.insert(ks, val);
    }
    Ok(J::Obj(Rc::new(m)))
}

fn from_entries(v: &J) -> Result<J, JE> {
    match v {
        J::Arr(a) => from_entries_slice(a),
        _ => {
            let owned = iter_items(v)?;
            from_entries_slice(&owned)
        }
    }
}

fn cmp_key_vecs(a: &[J], b: &[J]) -> std::cmp::Ordering {
    for (p, q) in a.iter().zip(b.iter()) {
        let c = cmp(p, q);
        if !c.is_eq() {
            return c;
        }
    }
    a.len().cmp(&b.len())
}

fn jq_flatten(items: &[J], depth: Option<usize>, guard: usize, out: &mut Vec<J>) -> Result<(), JE> {
    if guard > MAX_EVAL_DEPTH as usize {
        return Err("flatten nested too deeply".to_string().into());
    }
    if depth == Some(0) {
        out.extend_from_slice(items);
        return Ok(());
    }
    for x in items {
        if let J::Arr(sub) = x {
            jq_flatten(sub, depth.map(|d| d - 1), guard + 1, out)?;
        } else {
            out.push(x.clone());
        }
    }
    Ok(())
}

fn jq_contains_rec(a: &J, b: &J) -> bool {
    match (a, b) {
        (J::Str(sa), J::Str(sb)) => sa.contains(sb.as_ref()),
        (J::Arr(aa), J::Arr(ab)) => ab.iter().all(|y| aa.iter().any(|x| jq_contains_rec(x, y))),
        (J::Obj(oa), J::Obj(ob)) => ob.iter().all(|(k, vb)| oa.get(k).is_some_and(|va| jq_contains_rec(va, vb))),
        _ if a.rank() == b.rank() => cmp(a, b).is_eq(),
        _ => false,
    }
}

fn jq_contains(a: &J, b: &J) -> Result<bool, JE> {
    if a.rank() != b.rank() {
        return Err(format!("{} ({}) and {} ({}) cannot have their containment checked", a.kind(), short(a), b.kind(), short(b)).into());
    }
    Ok(jq_contains_rec(a, b))
}

fn iter_items(v: &J) -> Result<Vec<J>, JE> {
    match v {
        J::Arr(a) => Ok(a.to_vec()),
        J::Obj(o) => Ok(o.iter().map(|(_, x)| x.clone()).collect()),
        _ => Err(format!("Cannot iterate over {}{}", v.kind(), if matches!(v, J::Null) { String::new() } else { format!(" ({})", short(v)) }).into()),
    }
}

/// Run filter `f` on input `v`, handing each output to `out` as it is produced (so outputs made
/// before an error are still printed, like jq's generators).
#[inline]
fn eval_leaf_ref<'a>(f: &'a F, v: &'a J) -> Option<&'a J> {
    const J_NULL: &J = &J::Null;
    match f {
        F::Identity => Some(v),
        F::Lit(j) => Some(j),
        F::Index(t, k, _opt) if matches!(**t, F::Identity) => {
            if let F::Lit(J::Str(ks)) = &**k {
                match v {
                    J::Obj(o) => Some(o.get(ks).unwrap_or(J_NULL)),
                    J::Null => Some(J_NULL),
                    _ => None,
                }
            } else {
                None
            }
        }
        _ => None,
    }
}

#[inline]
fn eval_bin_fast(o: &'static str, a: &F, b: &F, v: &J) -> Option<Result<J, JE>> {
    let l = eval_leaf_ref(a, v)?;
    let r = eval_leaf_ref(b, v)?;
    Some(match o {
        "==" => Ok(J::Bool(cmp(l, r).is_eq())),
        "!=" => Ok(J::Bool(!cmp(l, r).is_eq())),
        "<" => Ok(J::Bool(cmp(l, r).is_lt())),
        "<=" => Ok(J::Bool(cmp(l, r).is_le())),
        ">" => Ok(J::Bool(cmp(l, r).is_gt())),
        ">=" => Ok(J::Bool(cmp(l, r).is_ge())),
        _ => arith(o, l, r).map_err(JE::from),
    })
}

#[inline]
fn eval_pred_fast(f: &F, v: &J) -> Option<Result<bool, JE>> {
    match f {
        F::And(a, b) => match eval_pred_fast(a, v)? {
            Ok(false) => Some(Ok(false)),
            Ok(true) => eval_pred_fast(b, v),
            Err(e) => Some(Err(e)),
        },
        F::Or(a, b) => match eval_pred_fast(a, v)? {
            Ok(true) => Some(Ok(true)),
            Ok(false) => eval_pred_fast(b, v),
            Err(e) => Some(Err(e)),
        },
        F::Pipe(a, b) if matches!(&**b, F::Call("not", args) if args.is_empty()) => {
            match eval_pred_fast(a, v)? {
                Ok(r) => Some(Ok(!r)),
                Err(e) => Some(Err(e)),
            }
        }
        F::Bin(o, a, b) => Some(eval_bin_fast(o, a, b, v)?.map(|j| j.truthy())),
        _ => eval_leaf_ref(f, v).map(|j| Ok(j.truthy())),
    }
}

fn eval(f: &F, v: &J, env: &Env, out: &mut dyn FnMut(J) -> R) -> R {
    // Leaf and simple single-output filters cannot recurse: short-circuit before TLS depth tracking and Vec allocation.
    match f {
        F::Identity => return out(v.clone()),
        F::Lit(j) => return out(j.clone()),
        F::Index(t, k, opt) if matches!(**t, F::Identity) => {
            if let F::Lit(kv) = &**k {
                return match index(v, kv) {
                    Ok(val) => out(val),
                    Err(_) if *opt => Ok(()),
                    Err(e) => Err(e.into()),
                };
            }
        }
        F::Bin(o, a, b) => {
            if let Some(res) = eval_bin_fast(o, a, b, v) {
                return out(res?);
            }
        }
        F::Call("select", args) if args.len() == 1 => {
            if let Some(res) = eval_pred_fast(&args[0], v) {
                return if res? { out(v.clone()) } else { Ok(()) };
            }
        }
        F::Pipe(a, b) => {
            if let F::Call("select", args) = &**a {
                if args.len() == 1 {
                    if let Some(res) = eval_pred_fast(&args[0], v) {
                        return if res? { eval(b, v, env, out) } else { Ok(()) };
                    }
                }
            }
            // Fused `map(f) | add` on arrays: accumulates numbers directly without allocating a
            // temporary `Vec<J>` / `Rc<Vec<J>>` or invoking per-element `eval` closures.
            if let (F::Call("map", margs), F::Call("add", aargs)) = (&**a, &**b) {
                if margs.len() == 1 && aargs.is_empty() {
                    if let J::Arr(arr) = v {
                        let (pred_opt, proj): (Option<&F>, &F) = match &margs[0] {
                            F::Pipe(pa, pb) => match &**pa {
                                F::Call("select", sargs) if sargs.len() == 1 => (Some(&sargs[0]), &**pb),
                                _ => (None, &margs[0]),
                            },
                            other => (None, other),
                        };
                        let mut sum = 0.0f64;
                        let mut any_num = false;
                        let mut acc: Option<J> = None;
                        let mut fast_ok = true;
                        for x in arr.iter() {
                            if let Some(pred) = pred_opt {
                                match eval_pred_fast(pred, x) {
                                    Some(Ok(true)) => {}
                                    Some(Ok(false)) => continue,
                                    Some(Err(e)) => return Err(e),
                                    None => {
                                        fast_ok = false;
                                        break;
                                    }
                                }
                            }
                            let Some(val) = eval_leaf_ref(proj, x) else {
                                fast_ok = false;
                                break;
                            };
                            match val {
                                J::Null => {}
                                J::Num(n, _) if acc.is_none() => {
                                    sum += *n;
                                    any_num = true;
                                }
                                other => {
                                    let base = acc.take().unwrap_or_else(|| if any_num { J::num(sum) } else { J::Null });
                                    acc = Some(arith("+", &base, other)?);
                                    any_num = false;
                                }
                            }
                        }
                        if fast_ok {
                            let res = match acc {
                                Some(j) => j,
                                None if any_num => J::num(sum),
                                None => J::Null,
                            };
                            return out(res);
                        }
                    }
                }
            }
        }
        _ => {}
    }
    // every nested filter (and every stage of a pipe, which runs inside the one before it) is a
    // native stack frame: cap them so a long pipeline cannot overflow the stack
    let d = EVAL_DEPTH.with(|c| {
        let d = c.get() + 1;
        c.set(d);
        d
    });
    let r = if d > MAX_EVAL_DEPTH {
        Err(JE::from(format!("filter nested too deeply when evaluated (more than {} levels)", MAX_EVAL_DEPTH)))
    } else {
        eval_inner(f, v, env, out)
    };
    EVAL_DEPTH.with(|c| c.set(d - 1));
    r
}

fn eval_inner(f: &F, v: &J, env: &Env, out: &mut dyn FnMut(J) -> R) -> R {
    match f {
        F::Identity => out(v.clone()),
        F::Lit(j) => out(j.clone()),
        F::Var(n) => match env.vars.iter().find(|(k, _)| k == n) {
            Some((_, j)) => out(j.clone()),
            None if n == "ENV" => {
                let o: Vec<(Rc<str>, J)> = match &env.env_vars {
                    Some(ev) => ev
                        .iter()
                        .map(|(k, v)| (Rc::from(k.as_str()), J::Str(v.as_str().into())))
                        .collect(),
                    None => std::env::vars()
                        .map(|(k, v)| (Rc::from(k.as_str()), J::Str(v.into())))
                        .collect(),
                };
                out(J::Obj(Rc::new(JObj::from_vec(o))))
            }
            None => Err(format!("${} is not defined", n).into()),
        },
        F::Index(t, k, opt) => {
            if let F::Lit(kv) = &**k {
                return eval(t, v, env, &mut |tv| match index(&tv, kv) {
                    Ok(val) => out(val),
                    Err(_) if *opt => Ok(()),
                    Err(e) => Err(e.into()),
                });
            }
            let ks = collect(k, v, env)?;
            eval(t, v, env, &mut |tv| {
                for kv in &ks {
                    match index(&tv, kv) {
                        Ok(val) => out(val)?,
                        Err(_) if *opt => {}
                        Err(e) => return Err(e.into()),
                    }
                }
                Ok(())
            })
        }
        F::Iterate(t, opt) => {
            if matches!(**t, F::Identity) {
                return match v {
                    J::Arr(a) => {
                        for x in a.iter() {
                            out(x.clone())?;
                        }
                        Ok(())
                    }
                    J::Obj(o) => {
                        for (_, x) in o.iter() {
                            out(x.clone())?;
                        }
                        Ok(())
                    }
                    _ if *opt => Ok(()),
                    _ => Err(format!(
                        "Cannot iterate over {}{}",
                        v.kind(),
                        if matches!(v, J::Null) { String::new() } else { format!(" ({})", short(v)) }
                    )
                    .into()),
                };
            }
            eval(t, v, env, &mut |tv| match &tv {
                J::Arr(a) => {
                    for x in a.iter() {
                        out(x.clone())?;
                    }
                    Ok(())
                }
                J::Obj(o) => {
                    for (_, x) in o.iter() {
                        out(x.clone())?;
                    }
                    Ok(())
                }
                _ if *opt => Ok(()),
                _ => Err(format!(
                    "Cannot iterate over {}{}",
                    tv.kind(),
                    if matches!(tv, J::Null) { String::new() } else { format!(" ({})", short(&tv)) }
                )
                .into()),
            })
        }
        F::Try(e) => {
            let r = eval(e, v, env, &mut |x| {
                out(x).map_err(|mut e| {
                    e.pass += 1;
                    e
                })
            });
            match r {
                Err(mut e) if e.pass > 0 => {
                    e.pass -= 1;
                    Err(e)
                }
                _ => Ok(()),
            }
        }
        F::Pipe(a, b) => eval(a, v, env, &mut |x| eval(b, &x, env, out)),
        F::Update(o, lhs, rhs) => update(o, lhs, rhs, v, env, out),
        F::Comma(items) => {
            for x in items {
                eval(x, v, env, out)?;
            }
            Ok(())
        }
        F::Bin(o, a, b) => {
            let rs = collect(b, v, env)?;
            let ls = collect(a, v, env)?;
            for r in &rs {
                for l in &ls {
                    out(match *o {
                        "==" => J::Bool(cmp(l, r).is_eq()),
                        "!=" => J::Bool(!cmp(l, r).is_eq()),
                        "<" => J::Bool(cmp(l, r).is_lt()),
                        "<=" => J::Bool(cmp(l, r).is_le()),
                        ">" => J::Bool(cmp(l, r).is_gt()),
                        ">=" => J::Bool(cmp(l, r).is_ge()),
                        _ => arith(o, l, r)?,
                    })?;
                }
            }
            Ok(())
        }
        F::And(a, b) => eval(a, v, env, &mut |l| {
            if !l.truthy() {
                return out(J::Bool(false));
            }
            eval(b, v, env, &mut |r| out(J::Bool(r.truthy())))
        }),
        F::Or(a, b) => eval(a, v, env, &mut |l| {
            if l.truthy() {
                return out(J::Bool(true));
            }
            eval(b, v, env, &mut |r| out(J::Bool(r.truthy())))
        }),
        F::Alt(a, b) => {
            let mut good = vec![];
            eval(a, v, env, &mut |x| {
                if x.truthy() {
                    good.push(x);
                }
                Ok(())
            })?;
            if good.is_empty() {
                eval(b, v, env, out)
            } else {
                for x in good {
                    out(x)?;
                }
                Ok(())
            }
        }
        F::Neg(e) => eval(e, v, env, &mut |x| match x {
            J::Num(n, lit) => {
                let nlit = lit.map(|l| {
                    l.strip_prefix('-')
                        .map(|r| Rc::from(r))
                        .unwrap_or_else(|| Rc::from(format!("-{}", l)))
                });
                out(J::Num(-n, nlit))
            }
            other => Err(format!("{} ({}) cannot be negated", other.kind(), short(&other)).into()),
        }),
        F::Collect(e) => {
            let items = match e {
                Some(e) => collect(e, v, env)?,
                None => vec![],
            };
            out(J::Arr(Rc::new(items)))
        }
        F::Object(items) => {
            // Ultra-fast path for `{id, name, score}` / `{k: .f, k2: lit}` where every key is a
            // literal string and every value is a single-output leaf (Identity / Lit / `.field`).
            let all_simple = items.iter().all(|(kf, vf)| {
                matches!(kf, F::Lit(J::Str(_)))
                    && match vf {
                        F::Identity | F::Lit(_) => true,
                        F::Index(t, k, _) => matches!(**t, F::Identity) && matches!(**k, F::Lit(_)),
                        _ => false,
                    }
            });
            if all_simple {
                let mut obj = JObj::with_capacity(items.len());
                for (kf, vf) in items {
                    let F::Lit(J::Str(ks)) = kf else { unreachable!() };
                    let val = match vf {
                        F::Identity => v.clone(),
                        F::Lit(j) => j.clone(),
                        F::Index(_, k, opt) => {
                            let F::Lit(kv) = &**k else { unreachable!() };
                            match index(v, kv) {
                                Ok(val) => val,
                                Err(_) if *opt => return Ok(()),
                                Err(e) => return Err(e.into()),
                            }
                        }
                        _ => unreachable!(),
                    };
                    obj.insert(ks.clone(), val);
                }
                return out(J::Obj(Rc::new(obj)));
            }
            // Fast path: most object constructors emit exactly one key & one value per entry.
            // Build one JObj in-place and only materialize Cartesian Vec<JObj> if any entry yields >1 output.
            let mut single: Option<JObj> = Some(JObj::with_capacity(items.len()));
            let mut acc: Vec<JObj> = Vec::new();
            for (kf, vf) in items {
                let mut k_first: Option<Rc<str>> = None;
                let mut k_extra: Vec<Rc<str>> = Vec::new();
                if let F::Lit(J::Str(ks)) = kf {
                    k_first = Some(ks.clone());
                } else {
                    eval(kf, v, env, &mut |k| {
                        let J::Str(ks) = k else {
                            return Err("Object keys must be strings".to_string().into());
                        };
                        if k_first.is_none() {
                            k_first = Some(ks);
                        } else {
                            k_extra.push(ks);
                        }
                        Ok(())
                    })?;
                }
                let mut v_first: Option<J> = None;
                let mut v_extra: Vec<J> = Vec::new();
                eval(vf, v, env, &mut |val| {
                    if v_first.is_none() {
                        v_first = Some(val);
                    } else {
                        v_extra.push(val);
                    }
                    Ok(())
                })?;
                let (Some(k0), Some(v0)) = (k_first, v_first) else {
                    return Ok(());
                };
                if k_extra.is_empty() && v_extra.is_empty() {
                    if let Some(ref mut obj) = single {
                        obj.insert(k0, v0);
                    } else {
                        for m in &mut acc {
                            m.insert(k0.clone(), v0.clone());
                        }
                    }
                } else {
                    if let Some(obj) = single.take() {
                        acc.push(obj);
                    }
                    let mut next = Vec::with_capacity(acc.len() * (1 + k_extra.len()) * (1 + v_extra.len()));
                    for base in &acc {
                        for k in std::iter::once(&k0).chain(k_extra.iter()) {
                            for val in std::iter::once(&v0).chain(v_extra.iter()) {
                                let mut m = base.clone();
                                m.insert(k.clone(), val.clone());
                                next.push(m);
                            }
                        }
                    }
                    acc = next;
                }
            }
            if let Some(obj) = single {
                out(J::Obj(Rc::new(obj)))?;
            } else {
                for m in acc {
                    out(J::Obj(Rc::new(m)))?;
                }
            }
            Ok(())
        }
        F::Call(name, args) => match *name {
            "empty" => Ok(()),
            "not" => out(J::Bool(!v.truthy())),
            "length" => out(length(v)?),
            "type" => out(J::Str(v.kind().into())),
            "keys" | "keys_unsorted" => match v {
                J::Obj(o) => {
                    let ks: Vec<Rc<str>> = if *name == "keys" { sorted_keys(o) } else { o.iter().map(|(k, _)| k.clone()).collect() };
                    out(J::Arr(Rc::new(ks.into_iter().map(J::Str).collect())))
                }
                J::Arr(a) => out(J::Arr(Rc::new((0..a.len()).map(|i| J::num(i as f64)).collect()))),
                _ => Err(format!("{} ({}) has no keys", v.kind(), short(v)).into()),
            },
            "add" => {
                let fold_slice = |items: &[J]| -> Result<J, JE> {
                    let mut idx = 0;
                    while idx < items.len() && matches!(items[idx], J::Null) {
                        idx += 1;
                    }
                    if idx >= items.len() {
                        return Ok(J::Null);
                    }
                    if let J::Num(first, _) = items[idx] {
                        let mut sum = first;
                        let mut k = idx + 1;
                        while k < items.len() {
                            match items[k] {
                                J::Num(x, _) => sum += x,
                                J::Null => {}
                                _ => {
                                    let mut acc = J::num(sum);
                                    for x in &items[k..] {
                                        acc = arith("+", &acc, x)?;
                                    }
                                    return Ok(acc);
                                }
                            }
                            k += 1;
                        }
                        return Ok(J::num(sum));
                    }
                    let mut acc = items[idx].clone();
                    for x in &items[idx + 1..] {
                        acc = arith("+", &acc, x)?;
                    }
                    Ok(acc)
                };
                match v {
                    J::Arr(a) => out(fold_slice(a)?),
                    J::Obj(o) => {
                        let mut acc = J::Null;
                        for (_, x) in o.iter() {
                            acc = arith("+", &acc, x)?;
                        }
                        out(acc)
                    }
                    _ => Err(format!(
                        "Cannot iterate over {}{}",
                        v.kind(),
                        if matches!(v, J::Null) { String::new() } else { format!(" ({})", short(v)) }
                    )
                    .into()),
                }
            }
            "has" => eval(&args[0], v, env, &mut |k| {
                let b = match (v, &k) {
                    (J::Null, J::Str(_)) | (J::Null, J::Num(..)) => false,
                    (J::Obj(_), J::Str(s)) => v.get(s).is_some(),
                    (J::Arr(a), J::Num(n, _)) => *n >= 0.0 && (*n as usize) < a.len(),
                    _ => return Err(format!("Cannot check whether {} has a {} key", v.kind(), k.kind()).into()),
                };
                out(J::Bool(b))
            }),
            "select" => eval(&args[0], v, env, &mut |c| if c.truthy() { out(v.clone()) } else { Ok(()) }),
            "to_entries" => out(to_entries(v)?),
            "from_entries" => out(from_entries(v)?),
            "with_entries" => {
                // to_entries | map(f) | from_entries
                let entries = to_entries(v)?;
                let mut res = Vec::new();
                if let J::Arr(a) = &entries {
                    res.reserve(a.len());
                    for x in a.iter() {
                        eval(&args[0], x, env, &mut |y| {
                            res.push(y);
                            Ok(())
                        })?;
                    }
                }
                out(from_entries_slice(&res)?)
            }
            "map" => match v {
                J::Arr(a) => {
                    let (pred_opt, proj): (Option<&F>, &F) = match &args[0] {
                        F::Pipe(pa, pb) => match &**pa {
                            F::Call("select", sargs) if sargs.len() == 1 => (Some(&sargs[0]), &**pb),
                            _ => (None, &args[0]),
                        },
                        other => (None, other),
                    };
                    let mut res = Vec::with_capacity(if pred_opt.is_some() { a.len() / 2 } else { a.len() });
                    let mut idx = 0usize;
                    while idx < a.len() {
                        let x = &a[idx];
                        if let Some(pred) = pred_opt {
                            match eval_pred_fast(pred, x) {
                                Some(Ok(true)) => {}
                                Some(Ok(false)) => {
                                    idx += 1;
                                    continue;
                                }
                                Some(Err(e)) => return Err(e),
                                None => break,
                            }
                        }
                        if let Some(val) = eval_leaf_ref(proj, x) {
                            res.push(val.clone());
                            idx += 1;
                        } else {
                            break;
                        }
                    }
                    for x in &a[idx..] {
                        eval(&args[0], x, env, &mut |y| {
                            res.push(y);
                            Ok(())
                        })?;
                    }
                    out(J::Arr(Rc::new(res)))
                }
                J::Obj(o) => {
                    let mut res = Vec::with_capacity(o.len());
                    for (_, x) in o.iter() {
                        eval(&args[0], x, env, &mut |y| {
                            res.push(y);
                            Ok(())
                        })?;
                    }
                    out(J::Arr(Rc::new(res)))
                }
                _ => Err(format!(
                    "Cannot iterate over {}{}",
                    v.kind(),
                    if matches!(v, J::Null) { String::new() } else { format!(" ({})", short(v)) }
                )
                .into()),
            },
            "values" => if matches!(v, J::Null) { Ok(()) } else { out(v.clone()) },
            "sort" => match v {
                J::Arr(a) => {
                    let mut res = a.to_vec();
                    res.sort_by(cmp);
                    out(J::Arr(Rc::new(res)))
                }
                _ => Err(format!("{} ({}) cannot be sorted, as it is not an array", v.kind(), short(v)).into()),
            },
            "unique" => match v {
                J::Arr(a) => {
                    let mut res = a.to_vec();
                    res.sort_by(cmp);
                    res.dedup_by(|x, y| cmp(x, y).is_eq());
                    out(J::Arr(Rc::new(res)))
                }
                _ => Err(format!("{} ({}) cannot be sorted, as it is not an array", v.kind(), short(v)).into()),
            },
            "reverse" => match v {
                J::Arr(a) => {
                    let mut res = a.to_vec();
                    res.reverse();
                    out(J::Arr(Rc::new(res)))
                }
                _ => Err(format!("Cannot reverse {} ({})", v.kind(), short(v)).into()),
            },
            "min" | "max" => match v {
                J::Arr(a) => {
                    let best = if *name == "min" {
                        a.iter().min_by(|x, y| cmp(x, y))
                    } else {
                        a.iter().max_by(|x, y| cmp(x, y))
                    };
                    out(best.cloned().unwrap_or(J::Null))
                }
                _ => Err(format!("{} ({}) cannot be iterated over", v.kind(), short(v)).into()),
            },
            "sort_by" | "group_by" | "unique_by" => match v {
                J::Arr(a) => {
                    // Zero-clone borrowed-key fast path for `sort_by(.field)` / `group_by(.field)` / `unique_by(.field)`
                    // on arrays of JSON objects/nulls (avoids cloning 50k+ key strings and invoking `eval` per item).
                    let simple_field: Option<&str> = match &args[0] {
                        F::Index(base, kf, _) if matches!(**base, F::Identity) => match &**kf {
                            F::Lit(J::Str(k)) => Some(k.as_ref()),
                            _ => None,
                        },
                        _ => None,
                    };
                    if let Some(fk) = simple_field {
                        if a.iter().all(|x| matches!(x, J::Obj(_) | J::Null)) {
                            let first_k = a.first().and_then(|x| x.get(fk));
                            // Fast path 1: all keys are finite canonical numbers (inline f64 sort, zero pointer chase).
                            if matches!(first_k, Some(J::Num(f, None)) if !f.is_nan()) {
                                let mut num_keys: Vec<(f64, usize)> = Vec::with_capacity(a.len());
                                let mut all_num = true;
                                for (idx, x) in a.iter().enumerate() {
                                    match x.get(fk) {
                                        Some(J::Num(f, None)) if !f.is_nan() => {
                                            num_keys.push((if *f == 0.0 { 0.0 } else { *f }, idx));
                                        }
                                        _ => {
                                            all_num = false;
                                            break;
                                        }
                                    }
                                }
                                if all_num {
                                    num_keys.sort_by(|(ka, _), (kb, _)| ka.total_cmp(kb));
                                    return match *name {
                                        "sort_by" => {
                                            let res = num_keys.into_iter().map(|(_, i)| a[i].clone()).collect();
                                            out(J::Arr(Rc::new(res)))
                                        }
                                        "unique_by" => {
                                            let mut res = Vec::new();
                                            let mut prev: Option<f64> = None;
                                            for (k, i) in num_keys {
                                                if prev.is_none_or(|p| p != k) {
                                                    res.push(a[i].clone());
                                                    prev = Some(k);
                                                }
                                            }
                                            out(J::Arr(Rc::new(res)))
                                        }
                                        _ => {
                                            let mut groups: Vec<J> = Vec::new();
                                            let mut cur: Vec<J> = Vec::new();
                                            let mut prev: Option<f64> = None;
                                            for (k, i) in num_keys {
                                                if let Some(p) = prev {
                                                    if p != k {
                                                        groups.push(J::Arr(Rc::new(std::mem::take(&mut cur))));
                                                        prev = Some(k);
                                                    }
                                                } else {
                                                    prev = Some(k);
                                                }
                                                cur.push(a[i].clone());
                                            }
                                            if !cur.is_empty() {
                                                groups.push(J::Arr(Rc::new(cur)));
                                            }
                                            out(J::Arr(Rc::new(groups)))
                                        }
                                    };
                                }
                            }
                            // Fast path 2: all keys are strings (inline &str sort, zero J::rank/cmp dispatch).
                            if matches!(first_k, Some(J::Str(_))) {
                                let mut str_keys: Vec<(&str, usize)> = Vec::with_capacity(a.len());
                                let mut all_str = true;
                                for (idx, x) in a.iter().enumerate() {
                                    match x.get(fk) {
                                        Some(J::Str(s)) => str_keys.push((s.as_ref(), idx)),
                                        _ => {
                                            all_str = false;
                                            break;
                                        }
                                    }
                                }
                                if all_str {
                                    str_keys.sort_by(|(ka, _), (kb, _)| ka.as_bytes().cmp(kb.as_bytes()));
                                    return match *name {
                                        "sort_by" => {
                                            let res = str_keys.into_iter().map(|(_, i)| a[i].clone()).collect();
                                            out(J::Arr(Rc::new(res)))
                                        }
                                        "unique_by" => {
                                            let mut res = Vec::new();
                                            let mut prev: Option<&str> = None;
                                            for (k, i) in str_keys {
                                                if prev.is_none_or(|p| p.as_bytes() != k.as_bytes()) {
                                                    res.push(a[i].clone());
                                                    prev = Some(k);
                                                }
                                            }
                                            out(J::Arr(Rc::new(res)))
                                        }
                                        _ => {
                                            let mut groups: Vec<J> = Vec::new();
                                            let mut cur: Vec<J> = Vec::new();
                                            let mut prev: Option<&str> = None;
                                            for (k, i) in str_keys {
                                                if let Some(p) = prev {
                                                    if p.as_bytes() != k.as_bytes() {
                                                        groups.push(J::Arr(Rc::new(std::mem::take(&mut cur))));
                                                        prev = Some(k);
                                                    }
                                                } else {
                                                    prev = Some(k);
                                                }
                                                cur.push(a[i].clone());
                                            }
                                            if !cur.is_empty() {
                                                groups.push(J::Arr(Rc::new(cur)));
                                            }
                                            out(J::Arr(Rc::new(groups)))
                                        }
                                    };
                                }
                            }
                            #[inline]
                            fn cmp_opt_j(a: Option<&J>, b: Option<&J>) -> std::cmp::Ordering {
                                match (a, b) {
                                    (Some(x), Some(y)) => cmp(x, y),
                                    (None, None) => std::cmp::Ordering::Equal,
                                    (None, Some(y)) => cmp(&J::Null, y),
                                    (Some(x), None) => cmp(x, &J::Null),
                                }
                            }
                            let mut keyed: Vec<(Option<&J>, usize)> = Vec::with_capacity(a.len());
                            for (idx, x) in a.iter().enumerate() {
                                keyed.push((x.get(fk), idx));
                            }
                            keyed.sort_by(|(ka, _), (kb, _)| cmp_opt_j(*ka, *kb));
                            return match *name {
                                "sort_by" => {
                                    let res = keyed.into_iter().map(|(_, i)| a[i].clone()).collect();
                                    out(J::Arr(Rc::new(res)))
                                }
                                "unique_by" => {
                                    let mut res = Vec::new();
                                    let mut prev: Option<Option<&J>> = None;
                                    for (k, i) in keyed {
                                        if prev.is_none_or(|p| !cmp_opt_j(p, k).is_eq()) {
                                            res.push(a[i].clone());
                                            prev = Some(k);
                                        }
                                    }
                                    out(J::Arr(Rc::new(res)))
                                }
                                _ => {
                                    let mut groups: Vec<J> = Vec::new();
                                    let mut cur: Vec<J> = Vec::new();
                                    let mut prev: Option<Option<&J>> = None;
                                    for (k, i) in keyed {
                                        if let Some(p) = prev {
                                            if !cmp_opt_j(p, k).is_eq() {
                                                groups.push(J::Arr(Rc::new(std::mem::take(&mut cur))));
                                                prev = Some(k);
                                            }
                                        } else {
                                            prev = Some(k);
                                        }
                                        cur.push(a[i].clone());
                                    }
                                    if !cur.is_empty() {
                                        groups.push(J::Arr(Rc::new(cur)));
                                    }
                                    out(J::Arr(Rc::new(groups)))
                                }
                            };
                        }
                    }
                    enum SortKey {
                        One(J),
                        Many(Vec<J>),
                    }
                    #[inline]
                    fn cmp_sort_key(a: &SortKey, b: &SortKey) -> std::cmp::Ordering {
                        match (a, b) {
                            (SortKey::One(x), SortKey::One(y)) => cmp(x, y),
                            (SortKey::One(x), SortKey::Many(ys)) => cmp_key_vecs(std::slice::from_ref(x), ys),
                            (SortKey::Many(xs), SortKey::One(y)) => cmp_key_vecs(xs, std::slice::from_ref(y)),
                            (SortKey::Many(xs), SortKey::Many(ys)) => cmp_key_vecs(xs, ys),
                        }
                    }
                    let mut keyed: Vec<(SortKey, usize)> = Vec::with_capacity(a.len());
                    for (idx, x) in a.iter().enumerate() {
                        let mut first: Option<J> = None;
                        let mut many: Option<Vec<J>> = None;
                        eval(&args[0], x, env, &mut |y| {
                            if let Some(ref mut v) = many {
                                v.push(y);
                            } else if let Some(f0) = first.take() {
                                many = Some(vec![f0, y]);
                            } else {
                                first = Some(y);
                            }
                            Ok(())
                        })?;
                        let key = if let Some(v) = many {
                            SortKey::Many(v)
                        } else if let Some(f0) = first {
                            SortKey::One(f0)
                        } else {
                            SortKey::Many(Vec::new())
                        };
                        keyed.push((key, idx));
                    }
                    keyed.sort_by(|(ka, _), (kb, _)| cmp_sort_key(ka, kb));
                    match *name {
                        "sort_by" => {
                            let res = keyed.into_iter().map(|(_, i)| a[i].clone()).collect();
                            out(J::Arr(Rc::new(res)))
                        }
                        "unique_by" => {
                            let mut res = Vec::new();
                            let mut prev: Option<SortKey> = None;
                            for (k, i) in keyed {
                                if prev.as_ref().is_none_or(|p| !cmp_sort_key(p, &k).is_eq()) {
                                    res.push(a[i].clone());
                                    prev = Some(k);
                                }
                            }
                            out(J::Arr(Rc::new(res)))
                        }
                        _ => {
                            // group_by
                            let mut groups: Vec<J> = Vec::new();
                            let mut cur: Vec<J> = Vec::new();
                            let mut prev: Option<SortKey> = None;
                            for (k, i) in keyed {
                                if let Some(ref p) = prev {
                                    if !cmp_sort_key(p, &k).is_eq() {
                                        groups.push(J::Arr(Rc::new(std::mem::take(&mut cur))));
                                        prev = Some(k);
                                    }
                                } else {
                                    prev = Some(k);
                                }
                                cur.push(a[i].clone());
                            }
                            if !cur.is_empty() {
                                groups.push(J::Arr(Rc::new(cur)));
                            }
                            out(J::Arr(Rc::new(groups)))
                        }
                    }
                }
                _ => Err(format!("{} ({}) cannot be sorted, as it is not an array", v.kind(), short(v)).into()),
            },
            "min_by" | "max_by" => match v {
                J::Arr(a) => {
                    if a.is_empty() {
                        return out(J::Null);
                    }
                    let want_max = *name == "max_by";
                    let mut best_idx = 0usize;
                    let mut best_k = collect(&args[0], &a[0], env)?;
                    for (idx, x) in a.iter().enumerate().skip(1) {
                        let k = collect(&args[0], x, env)?;
                        let ord = cmp_key_vecs(&k, &best_k);
                        if (want_max && !ord.is_lt()) || (!want_max && ord.is_lt()) {
                            best_idx = idx;
                            best_k = k;
                        }
                    }
                    out(a[best_idx].clone())
                }
                _ => Err(format!("{} ({}) cannot be iterated over", v.kind(), short(v)).into()),
            },
            "flatten" => match v {
                J::Arr(a) => {
                    if args.is_empty() {
                        let mut res = Vec::with_capacity(a.len());
                        jq_flatten(a, None, 0, &mut res)?;
                        out(J::Arr(Rc::new(res)))
                    } else {
                        eval(&args[0], v, env, &mut |d| {
                            let J::Num(n, _) = d else {
                                return Err("Flatten depth must be a number".to_string().into());
                            };
                            if n < 0.0 {
                                return Err("Flatten depth must not be negative".to_string().into());
                            }
                            let depth = if n.is_finite() { n.trunc().min(1024.0) as usize } else { 1024 };
                            let mut res = Vec::with_capacity(a.len());
                            jq_flatten(a, Some(depth), 0, &mut res)?;
                            out(J::Arr(Rc::new(res)))
                        })
                    }
                }
                _ => Err(format!("Cannot iterate over {} ({})", v.kind(), short(v)).into()),
            },
            "any" | "all" => {
                const SHORT_CIRCUIT: u32 = 1 << 30;
                let is_any = *name == "any";
                let items = iter_items(v)?;
                if args.is_empty() {
                    let b = if is_any {
                        items.iter().any(J::truthy)
                    } else {
                        items.iter().all(J::truthy)
                    };
                    out(J::Bool(b))
                } else {
                    let mut res = !is_any;
                    for x in &items {
                        let r = eval(&args[0], x, env, &mut |y| {
                            if is_any && y.truthy() {
                                res = true;
                                return Err(JE { msg: String::new(), pass: SHORT_CIRCUIT });
                            }
                            if !is_any && !y.truthy() {
                                res = false;
                                return Err(JE { msg: String::new(), pass: SHORT_CIRCUIT });
                            }
                            Ok(())
                        });
                        match r {
                            Ok(()) => {}
                            Err(e) if e.pass == SHORT_CIRCUIT => break,
                            Err(e) => return Err(e),
                        }
                    }
                    out(J::Bool(res))
                }
            }
            "first" => match v {
                J::Arr(a) => out(a.first().cloned().unwrap_or(J::Null)),
                _ => Err(format!("Cannot index {} with number", v.kind()).into()),
            },
            "last" => match v {
                J::Arr(a) => out(a.last().cloned().unwrap_or(J::Null)),
                _ => Err(format!("Cannot index {} with number", v.kind()).into()),
            },
            "nth" => eval(&args[0], v, env, &mut |n| {
                let J::Num(..) = n else {
                    return Err(format!("Cannot index {} with {}", v.kind(), n.kind()).into());
                };
                match v {
                    J::Arr(_) => out(index(v, &n).map_err(JE::from)?),
                    _ => Err(format!("Cannot index {} with number", v.kind()).into()),
                }
            }),
            "ascii_downcase" => match v {
                J::Str(s) => out(J::Str(s.to_ascii_lowercase().into())),
                _ => Err(format!("{} ({}) is not a string", v.kind(), short(v)).into()),
            },
            "ascii_upcase" => match v {
                J::Str(s) => out(J::Str(s.to_ascii_uppercase().into())),
                _ => Err(format!("{} ({}) is not a string", v.kind(), short(v)).into()),
            },
            "tonumber" => match v {
                J::Num(..) => out(v.clone()),
                J::Str(s) => {
                    let mut p = Parser::new(s.as_bytes());
                    p.ws();
                    match p.value(0) {
                        Ok(num @ J::Num(..)) => {
                            p.ws();
                            if p.i == s.len() {
                                out(num)
                            } else {
                                Err(format!("string ({}) cannot be parsed as a number", short(v)).into())
                            }
                        }
                        _ => Err(format!("string ({}) cannot be parsed as a number", short(v)).into()),
                    }
                }
                _ => Err(format!("{} ({}) cannot be parsed as a number", v.kind(), short(v)).into()),
            },
            "startswith" | "endswith" => {
                let is_start = *name == "startswith";
                eval(&args[0], v, env, &mut |arg| match (v, &arg) {
                    (J::Str(s), J::Str(p)) => {
                        let b = if is_start { s.starts_with(p.as_ref()) } else { s.ends_with(p.as_ref()) };
                        out(J::Bool(b))
                    }
                    _ => Err(format!("{}() requires string inputs", name).into()),
                })
            }
            "ltrimstr" | "rtrimstr" => {
                let is_left = *name == "ltrimstr";
                eval(&args[0], v, env, &mut |arg| match (v, &arg) {
                    (J::Str(s), J::Str(p)) => {
                        let trimmed = if is_left {
                            s.strip_prefix(p.as_ref()).unwrap_or(s)
                        } else {
                            s.strip_suffix(p.as_ref()).unwrap_or(s)
                        };
                        out(J::Str(trimmed.into()))
                    }
                    _ => out(v.clone()),
                })
            }
            "split" => eval(&args[0], v, env, &mut |sep| match (v, &sep) {
                (J::Str(s), J::Str(d)) => {
                    let parts: Vec<J> = if d.is_empty() {
                        s.chars().map(|c| J::Str(c.to_string().into())).collect()
                    } else if s.is_empty() {
                        Vec::new()
                    } else {
                        s.split(d.as_ref()).map(|p| J::Str(p.into())).collect()
                    };
                    out(J::Arr(Rc::new(parts)))
                }
                _ => Err("split input and separator must be strings".to_string().into()),
            }),
            "join" => eval(&args[0], v, env, &mut |sep| {
                let J::Str(d) = sep else {
                    return Err("join separator must be a string".to_string().into());
                };
                let push_item = |buf: &mut String, item: &J| -> Result<(), JE> {
                    match item {
                        J::Null => {}
                        J::Bool(b) => buf.push_str(if *b { "true" } else { "false" }),
                        J::Str(s) => buf.push_str(s),
                        J::Num(x, lit) => match lit {
                            Some(l) => buf.push_str(l),
                            None if x.is_finite() && x.fract() == 0.0 && x.abs() < 9_007_199_254_740_992.0 => {
                                if *x == 0.0 {
                                    buf.push_str(if x.is_sign_negative() { "-0" } else { "0" });
                                } else {
                                    push_i64_fast(buf, *x as i64);
                                }
                            }
                            None => buf.push_str(&fmt_num(*x)),
                        },
                        other => {
                            return Err(format!("string ({}) and {} ({}) cannot be added", short(&J::Str(d.clone())), other.kind(), short(other)).into());
                        }
                    }
                    Ok(())
                };
                let mut buf = String::new();
                match v {
                    J::Arr(a) => {
                        buf.reserve(a.len() * 8);
                        for (i, item) in a.iter().enumerate() {
                            if i > 0 {
                                buf.push_str(&d);
                            }
                            push_item(&mut buf, item)?;
                        }
                    }
                    J::Obj(o) => {
                        buf.reserve(o.len() * 8);
                        for (i, (_, item)) in o.iter().enumerate() {
                            if i > 0 {
                                buf.push_str(&d);
                            }
                            push_item(&mut buf, item)?;
                        }
                    }
                    _ => {
                        return Err(format!(
                            "Cannot iterate over {}{}",
                            v.kind(),
                            if matches!(v, J::Null) { String::new() } else { format!(" ({})", short(v)) }
                        )
                        .into());
                    }
                }
                out(J::Str(buf.into()))
            }),
            "contains" => eval(&args[0], v, env, &mut |arg| out(J::Bool(jq_contains(v, &arg)?))),
            "inside" => eval(&args[0], v, env, &mut |arg| out(J::Bool(jq_contains(&arg, v)?))),
            _ => Err(format!("unsupported: {}", name).into()),
        },
    }
}

// ------------------------------------------------------------------ the command

struct Opts {
    raw: bool,
    /// -j / --join-output: like -r, and no newline after each output
    join: bool,
    compact: bool,
    exit_status: bool,
    null_input: bool,
    slurp: bool,
    raw_input: bool,
    sort_keys: bool,
}

pub fn run(args: Vec<String>, io: &Io, cwd: PathBuf) -> i32 {
    run_with_env(args, io, cwd, None)
}

pub fn run_with_env(args: Vec<String>, io: &Io, cwd: PathBuf, env_override: Option<Vec<(String, String)>>) -> i32 {
    run_core(&args, io, cwd, env_override, None, None)
}

/// Zero-pipe / zero-thread in-memory `jq` for stdin-only `$(echo/printf ... | jq ...)` pipelines.
/// Returns `None` if files, `--rawfile`, `--slurpfile`, or `ENV` appear (caller falls back to `run`).
pub fn run_in_mem(args: &[String], input: &[u8], io: &Io, cwd: PathBuf) -> Option<(Vec<u8>, i32)> {
    // Reject file arguments, --rawfile/--slurpfile, or ENV references up front so side-effects stay intact.
    let mut filter_seen = false;
    let mut opts_done = false;
    let mut i = 0usize;
    while i < args.len() {
        let a = args[i].as_str();
        i += 1;
        if opts_done || !a.starts_with('-') || a == "-" {
            if !filter_seen {
                if a.contains("ENV") {
                    return None;
                }
                filter_seen = true;
            } else if a != "-" {
                return None;
            }
            continue;
        }
        match a {
            "--" => opts_done = true,
            "--rawfile" | "--slurpfile" => return None,
            "--arg" | "--argjson" => {
                if i + 1 >= args.len() {
                    return None;
                }
                i += 2;
            }
            _ => {}
        }
    }
    if !filter_seen {
        return None;
    }
    let mut out_bytes = Vec::new();
    let st = run_core(args, io, cwd, None, Some(input), Some(&mut out_bytes));
    Some((out_bytes, st))
}

fn run_core(
    args: &[String],
    io: &Io,
    cwd: PathBuf,
    env_override: Option<Vec<(String, String)>>,
    mem_in: Option<&[u8]>,
    mut mem_out: Option<&mut Vec<u8>>,
) -> i32 {
    let errw = |s: &str| io.write(2, s.as_bytes());
    let mut o = Opts { raw: false, join: false, compact: false, exit_status: false, null_input: false, slurp: false, raw_input: false, sort_keys: false };
    let mut vars: Vec<(String, J)> = vec![];
    let mut filter: Option<String> = None;
    let mut files: Vec<String> = vec![];
    let mut i = 0;
    let mut opts_done = false;
    while i < args.len() {
        let a = &args[i];
        i += 1;
        if opts_done || !a.starts_with('-') || a == "-" {
            if filter.is_none() {
                filter = Some(a.clone());
            } else {
                files.push(a.clone());
            }
            continue;
        }
        match a.as_str() {
            "--" => opts_done = true,
            "--raw-output" => o.raw = true,
            "--join-output" => {
                o.raw = true;
                o.join = true
            }
            "--compact-output" => o.compact = true,
            "--exit-status" => o.exit_status = true,
            "--null-input" => o.null_input = true,
            "--slurp" => o.slurp = true,
            "--raw-input" => o.raw_input = true,
            "--sort-keys" => o.sort_keys = true,
            "--rawfile" | "--slurpfile" => {
                if i + 1 >= args.len() {
                    io.errf(format_args!("jq: {} takes two parameters (e.g. {} varname filename)\n", a, a));
                    return 2;
                }
                let name = args[i].clone();
                let fname = &args[i + 1];
                i += 2;
                let p = crate::path::resolve(&cwd, fname);
                let data = match std::fs::read(&p) {
                    Ok(d) => d,
                    Err(e) => {
                        io.errf(format_args!("jq: error: Could not open file {}: {}\n", fname, crate::shell::io_err_text(&e)));
                        return 2;
                    }
                };
                if a == "--rawfile" {
                    let s = String::from_utf8_lossy(&data);
                    vars.push((name, J::Str(s.as_ref().into())));
                } else {
                    let mut parser = Parser::new(&data);
                    if data.starts_with(&[0xEF, 0xBB, 0xBF]) {
                        parser.i = 3;
                    }
                    let mut vals = Vec::new();
                    loop {
                        parser.ws();
                        if parser.i >= parser.s.len() {
                            break;
                        }
                        match parser.value(0) {
                            Ok(v) => vals.push(v),
                            Err(e) => {
                                io.errf(format_args!("jq: parse error: {} in --slurpfile {}\n", e, fname));
                                return 2;
                            }
                        }
                    }
                    vars.push((name, J::Arr(Rc::new(vals))));
                }
            }
            "--arg" | "--argjson" => {
                if i + 1 >= args.len() {
                    io.errf(format_args!("jq: {} takes two parameters (e.g. {} varname value)\n", a, a));
                    return 2;
                }
                let name = args[i].clone();
                let val = &args[i + 1];
                i += 2;
                let j = if a == "--arg" {
                    J::Str(val.as_str().into())
                } else {
                    let mut p = Parser::new(val.as_bytes());
                    match p.value(0).and_then(|v| {
                        p.ws();
                        if p.i < p.s.len() {
                            Err("trailing data".into())
                        } else {
                            Ok(v)
                        }
                    }) {
                        Ok(v) => v,
                        Err(_) => {
                            io.err("jq: Invalid JSON text passed to --argjson\n");
                            return 2;
                        }
                    }
                };
                vars.push((name, j));
            }
            s if !s.starts_with("--") => {
                for c in s[1..].chars() {
                    match c {
                        'r' => o.raw = true,
                        'j' => {
                            o.raw = true;
                            o.join = true
                        }
                        'c' => o.compact = true,
                        'e' => o.exit_status = true,
                        'n' => o.null_input = true,
                        's' => o.slurp = true,
                        'R' => o.raw_input = true,
                        'S' => o.sort_keys = true,
                        _ => {
                            io.errf(format_args!("jq: error: unsupported option -{}\n", c));
                            return 2;
                        }
                    }
                }
            }
            _ => {
                io.errf(format_args!("jq: error: unsupported option {}\n", a));
                return 2;
            }
        }
    }
    let Some(filter) = filter else {
        errw("Usage:\tjq [OPTIONS] FILTER [FILES...]\n");
        return 2;
    };
    let prog = match compile(&filter) {
        Ok(p) => p,
        Err(e) => {
            if e.starts_with("unsupported") {
                io.errf(format_args!("jq: error: {}\n", e));
            } else {
                io.errf(format_args!("jq: error: {}\njq: 1 compile error\n", e));
            }
            return 3;
        }
    };
    let env = Env { vars, env_vars: env_override.map(Rc::new) };
    let mut out = if let Some(mi) = mem_in {
        String::with_capacity(mi.len().clamp(64, 64 * 1024))
    } else {
        String::with_capacity(64 * 1024)
    };
    let is_mem_out = mem_out.is_some();
    // jq 1.7: the exit status is that of the last input (5 if it hit an error); with -e, an input
    // without errors leaves it to the last value printed so far (none: 4, false/null: 1).
    let mut last_err = false;
    let mut open_err = false;
    let mut last: Option<bool> = None; // truthiness of the last output
    let mut broken = false;
    // Pre-analyze simple streaming filter shapes for zero-allocation NDJSON execution:
    // 1. Single field `.field` (direct-by-ref lookup + dump)
    // 2. `[select(pred) |] {k1: leaf1, ...}` with distinct static keys (direct-to-out dump)
    // 3. Chain of simple single-field updates (`.val += 1 | .cat = "x"`) mutated in-place on owned JObj
    enum FastObjVal<'a> {
        Identity,
        Lit(&'a J),
        Field(&'a str),
    }
    enum FastUpdateRhs<'a> {
        Lit(&'a J),
        Field(&'a str),
    }
    struct FastUpdateStep<'a> {
        op: &'static str,
        key: &'a Rc<str>,
        rhs: FastUpdateRhs<'a>,
    }
    enum FastProg<'a> {
        None,
        Identity,
        Field(&'a str, bool),
        ObjProj(Option<&'a F>, Vec<(&'a str, FastObjVal<'a>)>),
        UpdateChain(Vec<FastUpdateStep<'a>>),
    }
    fn collect_fast_updates<'a>(f: &'a F, out: &mut Vec<FastUpdateStep<'a>>) -> bool {
        match f {
            F::Pipe(a, b) => collect_fast_updates(a, out) && collect_fast_updates(b, out),
            F::Update(op, lhs, rhs) if *op != "|=" => {
                let F::Index(t, k, false) = &**lhs else { return false };
                if !matches!(**t, F::Identity) {
                    return false;
                }
                let F::Lit(J::Str(key)) = &**k else { return false };
                let r = match &**rhs {
                    F::Lit(j) => FastUpdateRhs::Lit(j),
                    F::Index(rt, rk, false) if matches!(**rt, F::Identity) => {
                        if let F::Lit(J::Str(rk_s)) = &**rk {
                            FastUpdateRhs::Field(rk_s)
                        } else {
                            return false;
                        }
                    }
                    _ => return false,
                };
                out.push(FastUpdateStep { op: *op, key, rhs: r });
                true
            }
            _ => false,
        }
    }
    fn try_simple_obj_proj<'a>(f: &'a F) -> Option<Vec<(&'a str, FastObjVal<'a>)>> {
        let F::Object(items) = f else { return None };
        let mut fields: Vec<(&'a str, FastObjVal<'a>)> = Vec::with_capacity(items.len());
        for (kf, vf) in items {
            let F::Lit(J::Str(ks)) = kf else { return None };
            if fields.iter().any(|(prev, _)| *prev == &**ks) {
                return None;
            }
            let val = match vf {
                F::Identity => FastObjVal::Identity,
                F::Lit(j) => FastObjVal::Lit(j),
                F::Index(t, k, false) if matches!(**t, F::Identity) => {
                    let F::Lit(J::Str(fk)) = &**k else { return None };
                    FastObjVal::Field(fk)
                }
                _ => return None,
            };
            fields.push((ks, val));
        }
        Some(fields)
    }
    let fast_prog: FastProg<'_> = if matches!(prog, F::Identity) {
        FastProg::Identity
    } else if let F::Index(ref t, ref k, opt) = prog {
        if matches!(**t, F::Identity) {
            if let F::Lit(J::Str(ref ks)) = **k {
                FastProg::Field(ks, opt)
            } else {
                FastProg::None
            }
        } else {
            FastProg::None
        }
    } else if !o.sort_keys {
        let mut upds = Vec::new();
        if collect_fast_updates(&prog, &mut upds) && !upds.is_empty() {
            FastProg::UpdateChain(upds)
        } else if let Some(fields) = try_simple_obj_proj(&prog) {
            FastProg::ObjProj(None, fields)
        } else if let F::Pipe(ref a, ref b) = prog {
            if let F::Call("select", ref args) = **a {
                if args.len() == 1 {
                    if let Some(fields) = try_simple_obj_proj(b) {
                        FastProg::ObjProj(Some(&args[0]), fields)
                    } else {
                        FastProg::None
                    }
                } else {
                    FastProg::None
                }
            } else {
                FastProg::None
            }
        } else {
            FastProg::None
        }
    } else {
        let mut upds = Vec::new();
        if collect_fast_updates(&prog, &mut upds) && !upds.is_empty() {
            FastProg::UpdateChain(upds)
        } else {
            FastProg::None
        }
    };
    let indent = if o.compact { None } else { Some(2) };
    let mut run_one = |v: J, loc_fn: &dyn Fn() -> String, out: &mut String| -> (bool, Option<Rc<JObj>>) {
        const J_NULL: &J = &J::Null;
        let unwrap_obj = |val: J| -> Option<Rc<JObj>> {
            match val {
                J::Obj(rc) if Rc::strong_count(&rc) == 1 => Some(rc),
                _ => None,
            }
        };
        if let FastProg::UpdateChain(ref steps) = fast_prog {
            if let J::Obj(mut rc) = v {
                let jo = Rc::make_mut(&mut rc);
                let mut err_msg: Option<String> = None;
                for step in steps {
                    let rhs_val = match step.rhs {
                        FastUpdateRhs::Lit(j) => j.clone(),
                        FastUpdateRhs::Field(rk) => jo.get(rk).cloned().unwrap_or(J::Null),
                    };
                    match jo.pos(step.key) {
                        Some(idx) => {
                            let cur = &jo.as_slice()[idx].1;
                            let new_res = match step.op {
                                "=" => Ok(rhs_val),
                                "//=" => Ok(if cur.truthy() {
                                    cur.clone()
                                } else {
                                    rhs_val
                                }),
                                _ => arith(&step.op[..step.op.len() - 1], cur, &rhs_val),
                            };
                            match new_res {
                                Ok(nv) => jo.as_mut_slice()[idx].1 = nv,
                                Err(e) => {
                                    err_msg = Some(e);
                                    break;
                                }
                            }
                        }
                        None => {
                            let new_res = match step.op {
                                "=" | "//=" => Ok(rhs_val),
                                _ => arith(&step.op[..step.op.len() - 1], &J::Null, &rhs_val),
                            };
                            match new_res {
                                Ok(nv) => jo.insert(step.key.clone(), nv),
                                Err(e) => {
                                    err_msg = Some(e);
                                    break;
                                }
                            }
                        }
                    }
                }
                if let Some(msg) = err_msg {
                    errw_flush(io, out);
                    let loc = loc_fn();
                    io.errf(format_args!("jq: error (at {}): {}\n", loc, msg));
                    last_err = true;
                    return (true, Some(rc));
                }
                last = Some(true);
                dump_obj(out, &rc, indent, 0, o.sort_keys);
                if !o.join {
                    out.push('\n');
                }
                last_err = false;
                if !is_mem_out && out.len() > 64 * 1024 {
                    if !io.write(1, out.as_bytes()) {
                        return (false, Some(rc));
                    }
                    out.clear();
                }
                return (true, Some(rc));
            }
            // Non-object input (e.g. null, array, number): fall through to normal eval.
            let r = eval(&prog, &v, &env, &mut |r| {
                last = Some(r.truthy());
                match (&r, o.raw) {
                    (J::Str(s), true) => out.push_str(s),
                    _ => dump(out, &r, indent, 0, o.sort_keys),
                }
                if !o.join {
                    out.push('\n');
                }
                if !is_mem_out && out.len() > 64 * 1024 {
                    if !io.write(1, out.as_bytes()) {
                        return Err(JE { msg: String::new(), pass: u32::MAX });
                    }
                    out.clear();
                }
                Ok(())
            });
            return match r {
                Ok(()) => {
                    last_err = false;
                    (true, None)
                }
                Err(e) if e.pass == u32::MAX => (false, None),
                Err(e) => {
                    errw_flush(io, out);
                    let loc = loc_fn();
                    io.errf(format_args!("jq: error (at {}): {}\n", loc, e.msg));
                    last_err = true;
                    (true, None)
                }
            };
        }
        match &fast_prog {
            FastProg::Identity => {
                last = Some(v.truthy());
                match (&v, o.raw) {
                    (J::Str(s), true) => out.push_str(s),
                    _ => dump(out, &v, indent, 0, o.sort_keys),
                }
                if !o.join {
                    out.push('\n');
                }
                if !is_mem_out && out.len() > 64 * 1024 {
                    if !io.write(1, out.as_bytes()) {
                        return (false, unwrap_obj(v));
                    }
                    out.clear();
                }
                last_err = false;
                return (true, unwrap_obj(v));
            }
            FastProg::Field(ks, _opt) if matches!(v, J::Obj(_) | J::Null) => {
                let r = match &v {
                    J::Obj(obj) => obj.get(ks).unwrap_or(J_NULL),
                    J::Null => J_NULL,
                    _ => unreachable!(),
                };
                last = Some(r.truthy());
                match (r, o.raw) {
                    (J::Str(s), true) => out.push_str(s),
                    _ => dump(out, r, indent, 0, o.sort_keys),
                }
                if !o.join {
                    out.push('\n');
                }
                if !is_mem_out && out.len() > 64 * 1024 {
                    if !io.write(1, out.as_bytes()) {
                        return (false, unwrap_obj(v));
                    }
                    out.clear();
                }
                last_err = false;
                return (true, unwrap_obj(v));
            }
            FastProg::ObjProj(pred_opt, fields) if matches!(v, J::Obj(_) | J::Null) => {
                let mut ok_pred = true;
                if let Some(pred) = pred_opt {
                    match eval_pred_fast(pred, &v) {
                        Some(Ok(true)) => {}
                        Some(Ok(false)) => {
                            last_err = false;
                            return (true, unwrap_obj(v));
                        }
                        Some(Err(e)) => {
                            errw_flush(io, out);
                            let loc = loc_fn();
                            io.errf(format_args!("jq: error (at {}): {}\n", loc, e.msg));
                            last_err = true;
                            return (true, unwrap_obj(v));
                        }
                        None => ok_pred = false,
                    }
                }
                if ok_pred {
                    last = Some(true);
                    if fields.is_empty() {
                        out.push_str("{}");
                    } else {
                        out.push('{');
                        for (idx, (k, vf)) in fields.iter().enumerate() {
                            if idx > 0 {
                                out.push(',');
                            }
                            newline(out, indent, 1);
                            put_str(out, k);
                            out.push(':');
                            if indent.is_some() {
                                out.push(' ');
                            }
                            let val_ref: &J = match vf {
                                FastObjVal::Identity => &v,
                                FastObjVal::Lit(j) => j,
                                FastObjVal::Field(fk) => match &v {
                                    J::Obj(obj) => obj.get(fk).unwrap_or(J_NULL),
                                    J::Null => J_NULL,
                                    _ => unreachable!(),
                                },
                            };
                            dump(out, val_ref, indent, 1, false);
                        }
                        newline(out, indent, 0);
                        out.push('}');
                    }
                    if !o.join {
                        out.push('\n');
                    }
                    if out.len() > 64 * 1024 {
                        if !io.write(1, out.as_bytes()) {
                            return (false, unwrap_obj(v));
                        }
                        out.clear();
                    }
                    last_err = false;
                    return (true, unwrap_obj(v));
                }
            }
            _ => {}
        }
        let r = eval(&prog, &v, &env, &mut |r| {
            last = Some(r.truthy());
            match (&r, o.raw) {
                (J::Str(s), true) => out.push_str(s),
                _ => dump(out, &r, indent, 0, o.sort_keys),
            }
            if !o.join {
                out.push('\n');
            }
            if out.len() > 64 * 1024 {
                if !io.write(1, out.as_bytes()) {
                    return Err(JE { msg: String::new(), pass: u32::MAX });
                }
                out.clear();
            }
            Ok(())
        });
        match r {
            Ok(()) => {
                last_err = false;
                (true, unwrap_obj(v))
            }
            Err(e) if e.pass == u32::MAX => (false, unwrap_obj(v)),
            Err(e) => {
                errw_flush(io, out);
                let loc = loc_fn();
                io.errf(format_args!("jq: error (at {}): {}\n", loc, e.msg));
                last_err = true;
                (true, unwrap_obj(v))
            }
        }
    };
    let mut parse_failed = false;
    if o.null_input {
        broken = !run_one(J::Null, &|| "<unknown>".to_string(), &mut out).0;
    } else {
        let stdin_only = files.is_empty();
        if stdin_only {
            files.push("-".into());
        }
        let mut all = vec![];
        'files: for f in &files {
            let owned_data: Vec<u8>;
            let (name, data): (&str, &[u8]) = if f == "-" {
                if let Some(mi) = mem_in {
                    ("<stdin>", mi)
                } else {
                    let mut d = vec![];
                    if let Some(mut h) = io.fds[0].as_deref() {
                        let _ = h.read_to_end(&mut d);
                    }
                    owned_data = d;
                    ("<stdin>", &owned_data)
                }
            } else {
                let p = crate::path::resolve(&cwd, f);
                match std::fs::read(&p) {
                    Ok(d) => {
                        owned_data = d;
                        (f.as_str(), &owned_data)
                    }
                    Err(e) => {
                        if !is_mem_out { errw_flush(io, &mut out); }
                        io.errf(format_args!("jq: error: Could not open file {}: {}\n", f, crate::shell::io_err_text(&e)));
                        open_err = true;
                        continue;
                    }
                }
            };
            let loc_fn = || format!("{}:{}", name, memchr::memchr_iter(b'\n', data).count());
            if o.raw_input {
                let text = String::from_utf8_lossy(data);
                if o.slurp {
                    all.push(J::Str(text.as_ref().into()));
                } else {
                    let s = text.as_ref();
                    let mut pos = 0usize;
                    let bytes = s.as_bytes();
                    while pos < bytes.len() {
                        let end = memchr::memchr(b'\n', &bytes[pos..]).map_or(bytes.len(), |r| pos + r);
                        let line_end = if end > pos && bytes[end - 1] == b'\r' { end - 1 } else { end };
                        let v = J::Str(s[pos..line_end].into());
                        if !run_one(v, &loc_fn, &mut out).0 {
                            broken = true;
                            break 'files;
                        }
                        pos = if end < bytes.len() { end + 1 } else { bytes.len() };
                    }
                }
                continue;
            }
            let mut p = Parser::new(data);
            // a UTF-8 byte order mark is skipped
            if data.starts_with(&[0xEF, 0xBB, 0xBF]) {
                p.i = 3;
            }
            loop {
                p.ws();
                if p.i >= p.s.len() {
                    break;
                }
                match p.value(0) {
                    Ok(v) => {
                        if o.slurp {
                            all.push(v);
                        } else {
                            let (ok, rec) = run_one(v, &loc_fn, &mut out);
                            if let Some(jo) = rec {
                                p.recycle_obj(jo);
                            }
                            if !ok {
                                broken = true;
                                break 'files;
                            }
                        }
                    }
                    Err(e) => {
                        errw_flush(io, &mut out);
                        let line = p.line();
                        let col = p.i - p.s[..p.i.min(p.s.len())].iter().rposition(|&b| b == b'\n').map_or(0, |x| x + 1);
                        errw(&format!("jq: parse error: {} at line {}, column {}\n", e, line, col));
                        parse_failed = true;
                        break 'files;
                    }
                }
            }
        }
        if o.slurp && !parse_failed {
            let v = if o.raw_input {
                let mut joined = String::new();
                for item in all {
                    if let J::Str(s) = item {
                        joined.push_str(&s);
                    }
                }
                J::Str(joined.into())
            } else {
                J::Arr(Rc::new(all))
            };
            broken = !run_one(v, &|| "<unknown>".to_string(), &mut out).0;
        }
    }
    if broken {
        return 141;
    }
    if let Some(dst) = mem_out.as_deref_mut() {
        *dst = out.into_bytes();
    } else if !out.is_empty() && !io.write(1, out.as_bytes()) {
        return 141;
    }
    if parse_failed || last_err {
        return 5;
    }
    if open_err {
        return 2;
    }
    if o.exit_status {
        return match last {
            None => 4,
            Some(true) => 0,
            Some(false) => 1,
        };
    }
    0
}

/// Write pending stdout before an error message, so the two interleave like jq's.
fn errw_flush(io: &Io, out: &mut String) {
    if !out.is_empty() {
        io.write(1, out.as_bytes());
        out.clear();
    }
}

pub fn main(args: Vec<String>) -> i32 {
    let io = Io::from_std();
    let r = run(args, &io, std::env::current_dir().unwrap_or_default());
    crate::shell::flush_out();
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn literals_and_numbers() {
        assert_eq!(canonical_literal("1.50"), "1.50");
        assert_eq!(canonical_literal("1e2"), "1E+2");
        assert_eq!(canonical_literal("12e-1"), "1.2");
        assert_eq!(canonical_literal("0.0000001"), "1E-7");
        assert_eq!(canonical_literal("123e-8"), "0.00000123");
        assert_eq!(canonical_literal("-0"), "-0");
        assert_eq!(canonical_literal("100000000000000000000"), "100000000000000000000");
        assert_eq!(fmt_num(1e17), "1e+17");
        assert_eq!(fmt_num(1e16), "1e+16");
        assert_eq!(fmt_num(1.5e16), "15000000000000000");
        assert_eq!(fmt_num(0.00001), "1e-05");
        assert_eq!(fmt_num(0.0001), "0.0001");
        assert_eq!(fmt_num(1.0 / 3.0), "0.3333333333333333");
        assert_eq!(fmt_num(12345678901234567890.0), "12345678901234567000");
    }

    fn parse(src: &str) -> Result<J, String> {
        Parser::new(src.as_bytes()).value(0)
    }

    #[test]
    fn nesting_limits() {
        // JSON input: 256 levels like jq 1.7, the 257th is refused (no stack overflow at any depth)
        assert!(parse(&format!("{}{}", "[".repeat(256), "]".repeat(256))).is_ok());
        assert_eq!(parse(&format!("{}{}", "[".repeat(257), "]".repeat(257))).unwrap_err(), "Exceeds depth limit for parsing");
        assert!(parse(&"[".repeat(1_000_000)).is_err());
        assert!(parse(&format!("{}1{}", "{\"a\":".repeat(128), "}".repeat(128))).is_ok());
        assert!(parse(&format!("{}1{}", "{\"a\":".repeat(129), "}".repeat(129))).is_err());
        assert!(parse(&format!("{}[[]]{}", "{\"a\":".repeat(127), "}".repeat(127))).is_ok());
        assert!(parse(&format!("{}[[[]]]{}", "{\"a\":".repeat(127), "}".repeat(127))).is_err());
        // output deeper than 256 levels is elided like jq
        let mut v = J::Null;
        for _ in 0..300 {
            v = J::Arr(Rc::new(vec![v]));
        }
        let mut s = String::new();
        dump(&mut s, &v, None, 0, false);
        assert_eq!(s, format!("{}<skipped: too deep>{}", "[".repeat(257), "]".repeat(257)));
        // filter text: nesting capped, long flat chains fine, very long filters refused
        assert!(compile(&format!("{}.{}", "(".repeat(255), ")".repeat(255))).is_ok());
        assert!(compile(&format!("{}.{}", "(".repeat(300), ")".repeat(300))).unwrap_err().contains("nested too deeply"));
        assert!(compile(&format!("{}.{}", "[".repeat(100_000), "]".repeat(100_000))).is_err());
        assert!(compile(&vec!["1"; 4000].join(",")).is_ok());
        assert!(compile(&vec!["."; 4000].join("|")).is_ok());
        assert!(compile(&vec!["null"; 4000].join(" // ")).is_ok());
        assert!(compile(&vec!["1"; 6000].join("+")).unwrap_err().contains("too long"));
        // evaluation: a pipeline deeper than the limit is an error, not a stack overflow
        let env = Env { vars: vec![], env_vars: None };
        let deep = compile(&format!("{}length", "[.]|".repeat(600))).unwrap();
        let r = collect(&deep, &J::Null, &env);
        assert!(r.err().unwrap().msg.contains("nested too deeply"));
        let ok = compile(&format!("{}length", "[.]|".repeat(200))).unwrap();
        assert_eq!(collect(&ok, &J::Null, &env).ok().unwrap().len(), 1);
        assert_eq!(collect(&compile(&vec!["1"; 3000].join(",")).unwrap(), &J::Null, &env).ok().unwrap().len(), 3000);
    }
}

// ------------------------------------------------------------------ update-assignment

/// One step of a path: an object key or an array index.
type Path = Vec<J>;

/// The paths `f` refers to (jq's `path(f)`), each with the value found there. Only path
/// expressions: `.`, `.a`, `.[e]`, `.[]`, `?`, `|`, `,`, `select(f)`, `empty`.
fn paths(f: &F, v: &J, cur: &Path, env: &Env, out: &mut dyn FnMut(Path, J) -> R) -> R {
    let d = EVAL_DEPTH.with(|c| {
        let d = c.get() + 1;
        c.set(d);
        d
    });
    let r = if d > MAX_EVAL_DEPTH {
        Err(JE::from(format!("filter nested too deeply when evaluated (more than {} levels)", MAX_EVAL_DEPTH)))
    } else {
        paths_inner(f, v, cur, env, out)
    };
    EVAL_DEPTH.with(|c| c.set(d - 1));
    r
}

fn paths_inner(f: &F, v: &J, cur: &Path, env: &Env, out: &mut dyn FnMut(Path, J) -> R) -> R {
    match f {
        F::Identity => out(cur.clone(), v.clone()),
        F::Index(t, k, opt) => {
            let ks = collect(k, v, env)?;
            paths(t, v, cur, env, &mut |p, tv| {
                for kv in &ks {
                    match index(&tv, kv) {
                        Ok(x) => {
                            let mut q = p.clone();
                            q.push(kv.clone());
                            out(q, x)?;
                        }
                        Err(_) if *opt => {}
                        Err(e) => return Err(e.into()),
                    }
                }
                Ok(())
            })
        }
        F::Iterate(t, opt) => paths(t, v, cur, env, &mut |p, tv| {
            match &tv {
                J::Arr(a) => {
                    for (i, x) in a.iter().enumerate() {
                        let mut q = p.clone();
                        q.push(J::num(i as f64));
                        out(q, x.clone())?;
                    }
                }
                J::Obj(o) => {
                    for (k, x) in o.iter() {
                        let mut q = p.clone();
                        q.push(J::Str(k.clone()));
                        out(q, x.clone())?;
                    }
                }
                _ if *opt => {}
                _ => {
                    iter_items(&tv)?;
                }
            }
            Ok(())
        }),
        F::Try(e) => {
            let r = paths(e, v, cur, env, &mut |p, x| {
                out(p, x).map_err(|mut e| {
                    e.pass += 1;
                    e
                })
            });
            match r {
                Err(mut e) if e.pass > 0 => {
                    e.pass -= 1;
                    Err(e)
                }
                _ => Ok(()),
            }
        }
        F::Pipe(a, b) => paths(a, v, cur, env, &mut |p, x| paths(b, &x, &p, env, out)),
        F::Comma(items) => {
            for x in items {
                paths(x, v, cur, env, out)?;
            }
            Ok(())
        }
        F::Call("select", args) if args.len() == 1 => eval(&args[0], v, env, &mut |c| if c.truthy() { out(cur.clone(), v.clone()) } else { Ok(()) }),
        F::Call("empty", args) if args.is_empty() => Ok(()),
        _ => {
            // jq evaluates the expression and complains about its first result
            let mut first = None;
            let _ = eval(f, v, env, &mut |x| {
                if first.is_none() {
                    first = Some(x);
                }
                Ok(())
            });
            match first {
                Some(x) => Err(format!("Invalid path expression with result {}", short(&x)).into()),
                None => Ok(()),
            }
        }
    }
}

fn getpath(v: &J, p: &[J]) -> Result<J, JE> {
    let mut cur = v.clone();
    for k in p {
        if matches!(cur, J::Null) {
            return Ok(J::Null);
        }
        cur = index(&cur, k)?;
    }
    Ok(cur)
}

/// Normalize negative array indices along a path against `v` so duplicate paths (e.g. `.[0]` and
/// `.[-3]`, or repeated `.[0]`) deduplicate cleanly before reverse-order deletion.
fn normalize_path(v: &J, p: &[J]) -> Path {
    let mut out = Vec::with_capacity(p.len());
    let mut cur = v;
    for k in p {
        match (cur, k) {
            (J::Arr(a), J::Num(n, _)) if n.is_finite() => {
                let nf = n.floor();
                let idx = if nf < 0.0 { a.len() as f64 + nf } else { nf };
                out.push(J::num(idx));
                if idx >= 0.0 && (idx as usize) < a.len() {
                    cur = &a[idx as usize];
                } else {
                    cur = &J::Null;
                }
            }
            (J::Obj(_), J::Str(s)) => {
                out.push(k.clone());
                cur = cur.get(s).unwrap_or(&J::Null);
            }
            _ => {
                out.push(k.clone());
                cur = &J::Null;
            }
        }
    }
    out
}

/// jq's `delpaths`: longest / last paths first, so earlier indices stay valid.
fn delpaths(v: &J, ps: Vec<Path>) -> Result<J, JE> {
    let mut ps: Vec<Path> = ps.into_iter().map(|p| normalize_path(v, &p)).collect();
    crate::applets::sort_cold(&mut ps, |a, b| {
        for (x, y) in a.iter().zip(b.iter()) {
            let c = cmp(x, y);
            if !c.is_eq() {
                return c;
            }
        }
        a.len().cmp(&b.len())
    });
    ps.dedup_by(|a, b| a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| cmp(x, y).is_eq()));
    let mut cur = v.clone();
    for p in ps.iter().rev() {
        cur = delpath(&cur, p)?;
    }
    Ok(cur)
}

fn delpath(v: &J, p: &[J]) -> Result<J, JE> {
    let Some((k, rest)) = p.split_first() else { return Ok(J::Null) };
    match (v, k) {
        (J::Null, _) => Ok(J::Null),
        (J::Obj(o), J::Str(s)) => {
            let mut m = (**o).clone();
            if let Some(i) = m.pos(s) {
                if rest.is_empty() {
                    m.remove_at(i);
                } else {
                    let x = delpath(&m.as_slice()[i].1, rest)?;
                    m.as_mut_slice()[i].1 = x;
                }
            }
            Ok(J::Obj(Rc::new(m)))
        }
        (J::Arr(a), J::Num(n, _)) => {
            let mut a: Vec<J> = (**a).clone();
            let n = n.floor();
            let i = if n < 0.0 { a.len() as f64 + n } else { n };
            if i < 0.0 || i as usize >= a.len() {
                return Ok(J::Arr(Rc::new(a)));
            }
            let i = i as usize;
            if rest.is_empty() {
                a.remove(i);
            } else {
                let x = delpath(&a[i], rest)?;
                a[i] = x;
            }
            Ok(J::Arr(Rc::new(a)))
        }
        _ => Err(JE::from(index(v, k).err().unwrap_or_else(|| format!("Cannot delete field at index of {}", v.kind())))),
    }
}

fn all_paths(lhs: &F, v: &J, env: &Env) -> Result<Vec<Path>, JE> {
    let mut ps = vec![];
    paths(lhs, v, &vec![], env, &mut |p, _| {
        ps.push(p);
        Ok(())
    })?;
    Ok(ps)
}

fn setpath_owned(v: J, p: &[J], new: J) -> Result<J, JE> {
    let Some((k, rest)) = p.split_first() else { return Ok(new) };
    match (v, k) {
        (J::Obj(mut o), J::Str(s)) => {
            let m = Rc::make_mut(&mut o);
            match m.pos(s) {
                Some(i) => {
                    let prev = std::mem::replace(&mut m.as_mut_slice()[i].1, J::Null);
                    match setpath_owned(prev, rest, new) {
                        Ok(x) => m.as_mut_slice()[i].1 = x,
                        Err(e) => return Err(e),
                    }
                }
                None => {
                    let x = setpath_owned(J::Null, rest, new)?;
                    m.insert(s.clone(), x);
                }
            }
            Ok(J::Obj(o))
        }
        (J::Null, J::Str(s)) => Ok(J::Obj(Rc::new(JObj::from_vec(vec![(s.clone(), setpath_owned(J::Null, rest, new)?)])))),
        (J::Arr(mut a_rc), J::Num(n, _)) => {
            if !n.is_finite() {
                return Err("Array index too large".to_string().into());
            }
            let a = Rc::make_mut(&mut a_rc);
            let n = n.floor();
            let i = if n < 0.0 { a.len() as f64 + n } else { n };
            if i < 0.0 {
                return Err("Out of bounds negative array index".to_string().into());
            }
            const MAX_JQ_ARRAY_IDX: f64 = 1_000_000.0;
            if i > MAX_JQ_ARRAY_IDX {
                return Err("Array index too large".to_string().into());
            }
            let i = i as usize;
            if i >= a.len() {
                a.resize(i + 1, J::Null);
            }
            let prev = std::mem::replace(&mut a[i], J::Null);
            a[i] = setpath_owned(prev, rest, new)?;
            Ok(J::Arr(a_rc))
        }
        (J::Null, J::Num(n, _)) => {
            if !n.is_finite() {
                return Err("Array index too large".to_string().into());
            }
            let n = n.floor();
            if n < 0.0 {
                return Err("Out of bounds negative array index".to_string().into());
            }
            const MAX_JQ_ARRAY_IDX: f64 = 1_000_000.0;
            if n > MAX_JQ_ARRAY_IDX {
                return Err("Array index too large".to_string().into());
            }
            let i = n as usize;
            let mut a = vec![J::Null; i + 1];
            a[i] = setpath_owned(J::Null, rest, new)?;
            Ok(J::Arr(Rc::new(a)))
        }
        (other, k) => Err(JE::from(index(&other, k).err().unwrap_or_else(|| format!("Cannot update field at object index of {}", other.kind())))),
    }
}

/// jq 1.7's definitions: `lhs |= f` updates each path with the first output of `f` (no output:
/// the path is deleted); `lhs = rhs` and `lhs op= rhs` run once per output `$x` of `rhs` (taken
/// on the original input) and set each path to `$x` / `getpath op $x` / `getpath // $x`.
fn update(o: &str, lhs: &F, rhs: &F, v: &J, env: &Env, out: &mut dyn FnMut(J) -> R) -> R {
    // Fast path for single-field updates like `.score += 1`, `.x = 0`, `.extra = .cat`, `.a //= "d"`:
    // skips all_paths Vec<Path>, collect(rhs) Vec<J>, and double key lookup.
    if o != "|=" {
        if let F::Index(t, k, false) = lhs {
            if matches!(**t, F::Identity) {
                if let F::Lit(J::Str(key)) = &**k {
                    if let J::Obj(obj_rc) = v {
                        let rhs_fast: Option<J> = match rhs {
                            F::Lit(rhs_val) => Some(rhs_val.clone()),
                            F::Index(rt, rk, false) if matches!(**rt, F::Identity) => {
                                if let F::Lit(J::Str(rkey)) = &**rk {
                                    Some(obj_rc.get(rkey).cloned().unwrap_or(J::Null))
                                } else {
                                    None
                                }
                            }
                            _ => None,
                        };
                        if let Some(rhs_val) = rhs_fast {
                            let mut m = (**obj_rc).clone();
                            match m.pos(key) {
                                Some(i) => {
                                    let cur = &m.as_slice()[i].1;
                                    let new = match o {
                                        "=" => rhs_val,
                                        "//=" => if cur.truthy() { cur.clone() } else { rhs_val },
                                        _ => arith(&o[..o.len() - 1], cur, &rhs_val)?,
                                    };
                                    m.as_mut_slice()[i].1 = new;
                                }
                                None => {
                                    let new = match o {
                                        "=" | "//=" => rhs_val,
                                        _ => arith(&o[..o.len() - 1], &J::Null, &rhs_val)?,
                                    };
                                    m.insert(key.clone(), new);
                                }
                            }
                            return out(J::Obj(Rc::new(m)));
                        }
                    }
                }
            }
        }
    }
    let ps = all_paths(lhs, v, env)?;
    if o == "|=" {
        let mut cur = v.clone();
        let mut gone = vec![];
        for p in ps {
            let old = getpath(&cur, &p)?;
            let mut first = None;
            // stop after the first output (an error that every `?` on the way lets through)
            const STOP: &str = "\u{0}first output";
            let r = eval(rhs, &old, env, &mut |x| {
                if first.is_none() {
                    first = Some(x);
                }
                Err(JE { msg: STOP.into(), pass: 1 << 30 })
            });
            match r {
                Err(e) if e.msg == STOP => {}
                Err(e) => return Err(e),
                Ok(()) => {}
            }
            match first {
                Some(x) => cur = setpath_owned(cur, &p, x)?,
                None => gone.push(p),
            }
        }
        if !gone.is_empty() {
            cur = delpaths(&cur, gone)?;
        }
        return out(cur);
    }
    let xs = collect(rhs, v, env)?;
    for x in xs {
        let mut cur = v.clone();
        for p in &ps {
            let new = match o {
                "=" => x.clone(),
                "//=" => {
                    let old = getpath(&cur, p)?;
                    if old.truthy() {
                        old
                    } else {
                        x.clone()
                    }
                }
                _ => {
                    let old = getpath(&cur, p)?;
                    arith(&o[..o.len() - 1], &old, &x)?
                }
            };
            cur = setpath_owned(cur, p, new)?;
        }
        out(cur)?;
    }
    Ok(())
}
