//! Self-written GNU/POSIX-compatible `sed` applet (replaces `vendor/sed` + `fancy-regex`).
//! Operates directly on raw byte slices (`Vec<u8>`) via `regex::bytes::Regex` so non-UTF-8
//! encodings (such as GBK on Windows) pass through untouched without U+FFFD corruption.
//! Includes a compact zero-dependency backtracking matcher for patterns containing `\1..\9`.
use crate::applets::grep::{checked_bre_to_ere, translate_ere};
use crate::path;
use crate::shell::Io;
use regex::bytes::{CaptureLocations, Regex as BytesRegex, RegexBuilder};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::PathBuf;
use std::sync::Arc;

pub(crate) const LONG_OPTIONS: &[&str] = &[
    "--quiet", "--silent", "--posix", "--regexp-extended", "--null-data", "--separate",
    "--unbuffered", "--line-length", "--sandbox", "--follow-symlinks", "--in-place",
    "--expression", "--file", "--version", "--help",
];

// ===================================================================== regex engine

#[derive(Clone)]
struct FastRegex {
    utf8: BytesRegex,
    raw_pat: String,
    icase: bool,
    multiline: bool,
    wide_empty: bool,
    posix_alts: Option<(usize, Vec<(FastRegex, Vec<usize>)>)>,
}

impl FastRegex {
    fn new_with_alts(
        rust_pat: String,
        icase: bool,
        line_sep: Option<u8>,
        posix_alts: Option<(usize, Vec<(FastRegex, Vec<usize>)>)>,
        c_locale: bool,
        wide_empty: bool,
    ) -> Result<Self, String> {
        // With -zM the caller supplies a separate slice per NUL record.
        let multiline = line_sep == Some(b'\n');
        let utf8 = RegexBuilder::new(&rust_pat)
            .unicode(!c_locale)
            .case_insensitive(icase)
            .multi_line(multiline)
            .dot_matches_new_line(line_sep.is_none())
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self { utf8, raw_pat: rust_pat, icase, multiline, wide_empty, posix_alts })
    }

    #[inline]
    fn has_posix_alts(&self) -> bool {
        self.posix_alts.is_some()
    }

    fn caps_posix_at(&self, hay: &[u8], start: usize) -> Option<Vec<Option<(usize, usize)>>> {
        let (total_caps, ref alts) = *self.posix_alts.as_ref()?;
        let mut best: Option<Vec<Option<(usize, usize)>>> = None;
        let mut cand: Vec<Option<(usize, usize)>> = vec![None; total_caps];
        for (b, map) in alts {
            let re = &b.utf8;
            let mut locs = re.capture_locations();
            let Some(m) = re.captures_read_at(&mut locs, hay, start) else {
                continue;
            };
            cand.fill(None);
            for (li, &gi) in map.iter().enumerate() {
                cand[gi] = locs.get(li);
            }
            let better = match &best {
                None => true,
                Some(bv) => {
                    let (bs, be) = bv[0].unwrap();
                    // Leftmost-longest applies to the whole match.
                    // Equal spans retain the first branch's captures.
                    m.start() < bs || (m.start() == bs && m.end() > be)
                }
            };
            if better {
                best = Some(cand.clone());
            }
        }
        best
    }
}

#[derive(Clone)]
enum SedRegex {
    Fast(Arc<FastRegex>),
    Backref(Arc<BackrefRegex>, bool),
    Locale { fast: Arc<FastRegex>, fallback: Arc<BackrefRegex>, unicode_classes: bool },
    // GNU sed -zM runs the regex independently within each NUL record.
    NulLines(Arc<SedRegex>),
}

impl SedRegex {
    fn wide_empty(&self) -> bool {
        match self {
            SedRegex::Fast(f) | SedRegex::Locale { fast: f, .. } => f.wide_empty,
            SedRegex::Backref(_, wide) => *wide,
            SedRegex::NulLines(inner) => inner.wide_empty(),
        }
    }

    fn captures_len(&self) -> usize {
        match self {
            SedRegex::Fast(f) | SedRegex::Locale { fast: f, .. } => f.utf8.captures_len(),
            SedRegex::Backref(b, _) => b.num_groups + 1,
            SedRegex::NulLines(inner) => inner.captures_len(),
        }
    }

    // The byte regex handles valid Unicode boundaries. GNU sed also
    // classifies malformed bytes by their individual character values.
    fn for_record(&self, hay: &[u8]) -> Self {
        match self {
            SedRegex::Locale { fast, fallback, unicode_classes } => {
                if !hay.is_ascii() && (*unicode_classes || std::str::from_utf8(hay).is_err()) {
                    SedRegex::Backref(fallback.clone(), fast.wide_empty)
                } else {
                    SedRegex::Fast(fast.clone())
                }
            }
            _ => self.clone(),
        }
    }

    fn is_match(&self, hay: &[u8]) -> Result<bool, String> {
        match self {
            SedRegex::NulLines(inner) => {
                for line in hay.split(|&b| b == 0) {
                    if inner.is_match(line)? { return Ok(true); }
                }
                Ok(false)
            }
            SedRegex::Fast(f) => Ok(f.utf8.is_match(hay)),
            SedRegex::Backref(b, _) => Ok(b.find_at(hay, 0)?.is_some()),
            SedRegex::Locale { .. } => self.for_record(hay).is_match(hay),
        }
    }

    fn find_captures_at(
        &self, hay: &[u8], start: usize, record: &mut std::ops::Range<usize>,
    ) -> Result<Option<Vec<Option<(usize, usize)>>>, String> {
        match self {
            SedRegex::NulLines(inner) => {
                // Keep the current slice across global matches to avoid
                // scanning for the same terminator on every character.
                let mut pos = start;
                loop {
                    if record.start == record.end || pos > record.end {
                        let end = memchr::memchr(0, &hay[pos..]).map_or(hay.len(), |n| pos + n);
                        *record = pos..end;
                    }
                    let base = record.start;
                    if let Some(mut caps) = inner.find_captures_at(&hay[record.clone()], pos - base, record)? {
                        for (s, e) in caps.iter_mut().flatten() {
                            *s += base;
                            *e += base;
                        }
                        return Ok(Some(caps));
                    }
                    if record.end == hay.len() { return Ok(None); }
                    pos = record.end + 1;
                }
            }
            SedRegex::Fast(f) => Self::fast_caps(f, hay, start),
            SedRegex::Backref(b, _) => b.find_at(hay, start),
            SedRegex::Locale { .. } => self.for_record(hay).find_captures_at(hay, start, record),
        }
    }

    fn fast_caps(f: &FastRegex, hay: &[u8], start: usize) -> Result<Option<Vec<Option<(usize, usize)>>>, String> {
        if f.has_posix_alts() {
            return Ok(f.caps_posix_at(hay, start));
        }
        let re = &f.utf8;
        let mut locs = re.capture_locations();
        if re.captures_read_at(&mut locs, hay, start).is_none() {
            return Ok(None);
        }
        let n = locs.len();
        let mut out = Vec::with_capacity(n);
        for g in 0..n {
            out.push(locs.get(g));
        }
        Ok(Some(out))
    }
}

/// Detect numeric and PCRE named references outside bracket expressions.
/// The parser only interprets named references when PCRE mode is active.
pub(crate) fn has_backref(ere: &str) -> bool {
    regex_features(ere).backref
}

pub(super) fn has_word_boundary(ere: &str) -> bool {
    ere.contains('\\') && regex_features(ere).word_boundary
}

#[derive(Default)]
struct RegexFeatures {
    backref: bool,
    // GNU regex can restart a simple literal search at any byte. Locale
    // classes, ranges and word boundaries require character boundaries.
    multibyte: bool,
    word_boundary: bool,
}

fn regex_features(ere: &str) -> RegexFeatures {
    let mut features = RegexFeatures::default();
    let mut first_in_class = 0;
    let cs: Vec<char> = ere.chars().collect();
    let mut i = 0;
    let mut in_br = false;
    while i < cs.len() {
        let c = cs[i];
        if !in_br {
            if cs[i..].starts_with(&['(', '?', 'P', '=']) {
                features.backref = true;
            }
            if c == '\\' && i + 1 < cs.len() {
                if matches!(cs[i + 1], '1'..='9')
                    || (cs[i + 1..].starts_with(&['k', '<']) && (ere.contains("(?<") || ere.contains("(?P<")))
                {
                    features.backref = true;
                }
                features.word_boundary |= matches!(cs[i + 1], 'b' | 'B' | '<' | '>');
                features.multibyte |= matches!(cs[i + 1], 'w' | 'W' | 's' | 'S' | 'b' | 'B' | '<' | '>');
                i += 2;
                continue;
            }
            if c == '[' {
                in_br = true;
                i += 1;
                first_in_class = i;
                if i < cs.len() && cs[i] == '^' {
                    features.multibyte = true;
                    i += 1;
                }
                if i < cs.len() && cs[i] == ']' {
                    i += 1;
                }
                continue;
            }
        } else {
            features.multibyte |= !c.is_ascii()
                || (c == '-' && i > first_in_class && cs.get(i + 1) != Some(&']'));
            if c == '[' && i + 1 < cs.len() && matches!(cs[i + 1], ':' | '.' | '=') {
                features.multibyte = true;
                let kind = cs[i + 1];
                i += 2;
                while i + 1 < cs.len() && !(cs[i] == kind && cs[i + 1] == ']') {
                    i += 1;
                }
                i = (i + 2).min(cs.len());
                continue;
            }
            if c == ']' {
                in_br = false;
            }
        }
        i += 1;
    }
    features
}

// ── Compact backtracking matcher for patterns containing \1..\9 ────────────

#[derive(Clone)]
enum UnicodeProperty {
    Categories(u16),
    Ascii,
    Any,
    Assigned,
    Script(&'static [u32]),
}

// Unicode 16.0 Script_Extensions, as used by bare PCRE2 script names.
// Each pair is [start, end). A scalar is inside after an odd number of boundaries.
fn script_boundaries(name: &str) -> Option<&'static [u32]> {
    Some(match name {
        "latin" => &[
            0x41, 0x5b, 0x61, 0x7b, 0xaa, 0xab, 0xb7, 0xb8, 0xba, 0xbb, 0xc0, 0xd7, 0xd8, 0xf7, 0xf8, 0x2b9,
            0x2bc, 0x2bd, 0x2c7, 0x2c8, 0x2c9, 0x2cc, 0x2cd, 0x2ce, 0x2d7, 0x2d8, 0x2d9, 0x2da, 0x2e0, 0x2e5,
            0x300, 0x30f, 0x310, 0x312, 0x313, 0x314, 0x320, 0x321, 0x323, 0x326, 0x32d, 0x32f, 0x330, 0x332,
            0x358, 0x359, 0x35e, 0x35f, 0x363, 0x370, 0x485, 0x487, 0x951, 0x953, 0x10fb, 0x10fc, 0x1d00,
            0x1d26, 0x1d2c, 0x1d5d, 0x1d62, 0x1d66, 0x1d6b, 0x1d78, 0x1d79, 0x1dbf, 0x1df8, 0x1df9, 0x1e00,
            0x1f00, 0x202f, 0x2030, 0x2071, 0x2072, 0x207f, 0x2080, 0x2090, 0x209d, 0x20f0, 0x20f1, 0x212a,
            0x212c, 0x2132, 0x2133, 0x214e, 0x214f, 0x2160, 0x2189, 0x2c60, 0x2c80, 0x2e17, 0x2e18, 0xa700,
            0xa708, 0xa722, 0xa788, 0xa78b, 0xa7ce, 0xa7d0, 0xa7d2, 0xa7d3, 0xa7d4, 0xa7d5, 0xa7dd, 0xa7f2,
            0xa800, 0xa92e, 0xa92f, 0xab30, 0xab5b, 0xab5c, 0xab65, 0xab66, 0xab6a, 0xfb00, 0xfb07, 0xff21,
            0xff3b, 0xff41, 0xff5b, 0x10780, 0x10786, 0x10787, 0x107b1, 0x107b2, 0x107bb, 0x1df00, 0x1df1f,
            0x1df25, 0x1df2b,
        ],
        "greek" => &[
            0xb7, 0xb8, 0x300, 0x302, 0x304, 0x305, 0x306, 0x307, 0x308, 0x309, 0x313, 0x314, 0x342, 0x343,
            0x345, 0x346, 0x370, 0x378, 0x37a, 0x37e, 0x37f, 0x380, 0x384, 0x385, 0x386, 0x387, 0x388, 0x38b,
            0x38c, 0x38d, 0x38e, 0x3a2, 0x3a3, 0x3e2, 0x3f0, 0x400, 0x1d26, 0x1d2b, 0x1d5d, 0x1d62, 0x1d66,
            0x1d6b, 0x1dbf, 0x1dc2, 0x1f00, 0x1f16, 0x1f18, 0x1f1e, 0x1f20, 0x1f46, 0x1f48, 0x1f4e, 0x1f50,
            0x1f58, 0x1f59, 0x1f5a, 0x1f5b, 0x1f5c, 0x1f5d, 0x1f5e, 0x1f5f, 0x1f7e, 0x1f80, 0x1fb5, 0x1fb6,
            0x1fc5, 0x1fc6, 0x1fd4, 0x1fd6, 0x1fdc, 0x1fdd, 0x1ff0, 0x1ff2, 0x1ff5, 0x1ff6, 0x1fff, 0x205d,
            0x205e, 0x2126, 0x2127, 0xab65, 0xab66, 0x10140, 0x1018f, 0x101a0, 0x101a1, 0x1d200, 0x1d246,
        ],
        "cyrillic" => &[
            0x2bc, 0x2bd, 0x300, 0x303, 0x304, 0x305, 0x306, 0x307, 0x308, 0x309, 0x30b, 0x30c, 0x311, 0x312,
            0x400, 0x530, 0x1c80, 0x1c8b, 0x1d2b, 0x1d2c, 0x1d78, 0x1d79, 0x1df8, 0x1df9, 0x2de0, 0x2e00,
            0x2e43, 0x2e44, 0xa640, 0xa6a0, 0xfe2e, 0xfe30, 0x1e030, 0x1e06e, 0x1e08f, 0x1e090,
        ],
        "han" => &[
            0xb7, 0xb8, 0x2e80, 0x2e9a, 0x2e9b, 0x2ef4, 0x2f00, 0x2fd6, 0x2ff0, 0x3000, 0x3001, 0x3004, 0x3005,
            0x3012, 0x3013, 0x3020, 0x3021, 0x302e, 0x3030, 0x3031, 0x3037, 0x3040, 0x30fb, 0x30fc, 0x3190,
            0x31a0, 0x31c0, 0x31e6, 0x31ef, 0x31f0, 0x3220, 0x3248, 0x3280, 0x32b1, 0x32c0, 0x32cc, 0x32ff,
            0x3300, 0x3358, 0x3371, 0x337b, 0x3380, 0x33e0, 0x33ff, 0x3400, 0x4dc0, 0x4e00, 0xa000, 0xa700,
            0xa708, 0xf900, 0xfa6e, 0xfa70, 0xfada, 0xfe45, 0xfe47, 0xff61, 0xff66, 0x16fe2, 0x16fe4, 0x16ff0,
            0x16ff2, 0x1d360, 0x1d372, 0x1f250, 0x1f252, 0x20000, 0x2a6e0, 0x2a700, 0x2b73a, 0x2b740, 0x2b81e,
            0x2b820, 0x2cea2, 0x2ceb0, 0x2ebe1, 0x2ebf0, 0x2ee5e, 0x2f800, 0x2fa1e, 0x30000, 0x3134b, 0x31350,
            0x323b0,
        ],
        "hiragana" => &[
            0x3001, 0x3004, 0x3008, 0x3012, 0x3013, 0x3020, 0x3030, 0x3036, 0x3037, 0x3038, 0x303c, 0x303e,
            0x3041, 0x3097, 0x3099, 0x30a1, 0x30fb, 0x30fd, 0xfe45, 0xfe47, 0xff61, 0xff66, 0xff70, 0xff71,
            0xff9e, 0xffa0, 0x1b001, 0x1b120, 0x1b132, 0x1b133, 0x1b150, 0x1b153, 0x1f200, 0x1f201,
        ],
        "katakana" => &[
            0x305, 0x306, 0x323, 0x324, 0x3001, 0x3004, 0x3008, 0x3012, 0x3013, 0x3020, 0x3030, 0x3036, 0x3037,
            0x3038, 0x303c, 0x303e, 0x3099, 0x309d, 0x30a0, 0x3100, 0x31f0, 0x3200, 0x32d0, 0x32ff, 0x3300,
            0x3358, 0xfe45, 0xfe47, 0xff61, 0xffa0, 0x1aff0, 0x1aff4, 0x1aff5, 0x1affc, 0x1affd, 0x1afff,
            0x1b000, 0x1b001, 0x1b120, 0x1b123, 0x1b155, 0x1b156, 0x1b164, 0x1b168,
        ],
        "arabic" => &[
            0x600, 0x605, 0x606, 0x6dd, 0x6de, 0x700, 0x750, 0x780, 0x870, 0x88f, 0x890, 0x892, 0x897, 0x8e2,
            0x8e3, 0x900, 0x204f, 0x2050, 0x2e41, 0x2e42, 0xfb50, 0xfbc3, 0xfbd3, 0xfd90, 0xfd92, 0xfdc8,
            0xfdcf, 0xfdd0, 0xfdf0, 0xfe00, 0xfe70, 0xfe75, 0xfe76, 0xfefd, 0x102e0, 0x102fc, 0x10e60, 0x10e7f,
            0x10ec2, 0x10ec5, 0x10efc, 0x10f00, 0x1ee00, 0x1ee04, 0x1ee05, 0x1ee20, 0x1ee21, 0x1ee23, 0x1ee24,
            0x1ee25, 0x1ee27, 0x1ee28, 0x1ee29, 0x1ee33, 0x1ee34, 0x1ee38, 0x1ee39, 0x1ee3a, 0x1ee3b, 0x1ee3c,
            0x1ee42, 0x1ee43, 0x1ee47, 0x1ee48, 0x1ee49, 0x1ee4a, 0x1ee4b, 0x1ee4c, 0x1ee4d, 0x1ee50, 0x1ee51,
            0x1ee53, 0x1ee54, 0x1ee55, 0x1ee57, 0x1ee58, 0x1ee59, 0x1ee5a, 0x1ee5b, 0x1ee5c, 0x1ee5d, 0x1ee5e,
            0x1ee5f, 0x1ee60, 0x1ee61, 0x1ee63, 0x1ee64, 0x1ee65, 0x1ee67, 0x1ee6b, 0x1ee6c, 0x1ee73, 0x1ee74,
            0x1ee78, 0x1ee79, 0x1ee7d, 0x1ee7e, 0x1ee7f, 0x1ee80, 0x1ee8a, 0x1ee8b, 0x1ee9c, 0x1eea1, 0x1eea4,
            0x1eea5, 0x1eeaa, 0x1eeab, 0x1eebc, 0x1eef0, 0x1eef2,
        ],
        "hebrew" => &[
            0x307, 0x309, 0x591, 0x5c8, 0x5d0, 0x5eb, 0x5ef, 0x5f5, 0xfb1d, 0xfb37, 0xfb38, 0xfb3d, 0xfb3e,
            0xfb3f, 0xfb40, 0xfb42, 0xfb43, 0xfb45, 0xfb46, 0xfb50,
        ],
        "hangul" => &[
            0x1100, 0x1200, 0x3001, 0x3004, 0x3008, 0x3012, 0x3013, 0x3020, 0x302e, 0x3031, 0x3037, 0x3038,
            0x30fb, 0x30fc, 0x3131, 0x318f, 0x3200, 0x321f, 0x3260, 0x327f, 0xa960, 0xa97d, 0xac00, 0xd7a4,
            0xd7b0, 0xd7c7, 0xd7cb, 0xd7fc, 0xfe45, 0xfe47, 0xff61, 0xff66, 0xffa0, 0xffbf, 0xffc2, 0xffc8,
            0xffca, 0xffd0, 0xffd2, 0xffd8, 0xffda, 0xffdd,
        ],
        "devanagari" => &[
            0x2bc, 0x2bd, 0x900, 0x953, 0x955, 0x980, 0x1cd0, 0x1cf7, 0x1cf8, 0x1cfa, 0x20f0, 0x20f1, 0xa830,
            0xa83a, 0xa8e0, 0xa900, 0x11b00, 0x11b0a,
        ],
        _ => return None,
    })
}

impl UnicodeProperty {
    fn matches(&self, c: char) -> bool {
        let inside = |bounds: &[u32]| bounds.partition_point(|&n| n <= c as u32) % 2 == 1;
        match self {
            Self::Ascii => c.is_ascii(),
            Self::Any => true,
            Self::Script(bounds) => inside(bounds),
            Self::Assigned => {
                // The compact C category merges Cn with Cc, Cf, Co and Cs.
                // Retain the assigned Cc/Cf/Co ranges (char excludes surrogates).
                const ASSIGNED_OTHER: &[u32] = &[
                    0x0, 0x20, 0x7f, 0xa0, 0xad, 0xae, 0x600, 0x606, 0x61c, 0x61d, 0x6dd, 0x6de, 0x70f, 0x710,
                    0x890, 0x892, 0x8e2, 0x8e3, 0x180e, 0x180f, 0x200b, 0x2010, 0x202a, 0x202f, 0x2060, 0x2065,
                    0x2066, 0x2070, 0xe000, 0xf900, 0xfeff, 0xff00, 0xfff9, 0xfffc, 0x110bd, 0x110be, 0x110cd,
                    0x110ce, 0x13430, 0x13440, 0x1bca0, 0x1bca4, 0x1d173, 0x1d17b, 0xe0001, 0xe0002, 0xe0020,
                    0xe0080, 0xf0000, 0xffffe, 0x100000, 0x10fffe,
                ];
                unicode_category(c) != 10 || inside(ASSIGNED_OTHER)
            }
            Self::Categories(mask) => {
                (mask & (1 << 14) != 0 && c == '_')
                    || (mask & (1 << 15) != 0 && c.is_whitespace())
                    || mask & (1 << unicode_category(c)) != 0
            }
        }
    }
}

#[derive(Clone)]
enum PosixCls {
    Property(UnicodeProperty, bool),
    Alnum, Alpha, Blank, Cntrl, Digit, Graph, Lower, Print, Punct, Space, Upper, Xdigit, Word,
}

impl PosixCls {
    fn from_name(s: &str) -> Option<Self> {
        Some(match s {
            "alnum" => Self::Alnum,
            "alpha" => Self::Alpha,
            "blank" => Self::Blank,
            "cntrl" => Self::Cntrl,
            "digit" => Self::Digit,
            "graph" => Self::Graph,
            "lower" => Self::Lower,
            "print" => Self::Print,
            "punct" => Self::Punct,
            "space" => Self::Space,
            "upper" => Self::Upper,
            "xdigit" => Self::Xdigit,
            _ => return None,
        })
    }

    fn matches(&self, c: char) -> bool {
        match self {
            Self::Property(prop, neg) => prop.matches(c) != *neg,
            Self::Alnum => c.is_alphanumeric(),
            Self::Alpha => c.is_alphabetic(),
            Self::Blank => c == ' ' || c == '\t',
            Self::Cntrl => c.is_control(),
            Self::Digit => c.is_ascii_digit(),
            Self::Graph => super::grep::posix_graph(c),
            Self::Lower => c.is_lowercase(),
            Self::Print => !c.is_control(),
            Self::Punct => super::grep::posix_punct(c),
            Self::Space => super::grep::posix_space(c),
            Self::Upper => c.is_uppercase(),
            Self::Xdigit => c.is_ascii_hexdigit(),
            Self::Word => c.is_alphanumeric() || c == '_',
        }
    }
}

// Unicode 16.0.0 general category runs for PCRE. The slim regex
// build omits general categories. To regenerate, scan scalar values in
// order with unicodedata.category(chr(cp)), retaining Lu Ll Lt Lm Lo Nd
// and reducing the other categories to their first letter. At each change
// emit (cp << 4) | index in [Lu Ll Lt Lm Lo Nd N P S Z C M].
fn unicode_category(c: char) -> u32 {
    static RUNS: &[u32] = &[
        0xa, 0x209, 0x217, 0x248, 0x257, 0x2b8, 0x2c7, 0x305, 0x3a7, 0x3c8, 0x3f7,
        0x410, 0x5b7, 0x5e8, 0x5f7, 0x608, 0x611, 0x7b7, 0x7c8, 0x7d7, 0x7e8, 0x7fa,
        0xa09, 0xa17, 0xa28, 0xa77, 0xa88, 0xaa4, 0xab7, 0xac8, 0xada, 0xae8, 0xb26,
        0xb48, 0xb51, 0xb67, 0xb88, 0xb96, 0xba4, 0xbb7, 0xbc6, 0xbf7, 0xc00, 0xd78,
        0xd80, 0xdf1, 0xf78, 0xf81, 0x1000, 0x1011, 0x1020, 0x1031, 0x1040, 0x1051, 0x1060,
        0x1071, 0x1080, 0x1091, 0x10a0, 0x10b1, 0x10c0, 0x10d1, 0x10e0, 0x10f1, 0x1100, 0x1111,
        0x1120, 0x1131, 0x1140, 0x1151, 0x1160, 0x1171, 0x1180, 0x1191, 0x11a0, 0x11b1, 0x11c0,
        0x11d1, 0x11e0, 0x11f1, 0x1200, 0x1211, 0x1220, 0x1231, 0x1240, 0x1251, 0x1260, 0x1271,
        0x1280, 0x1291, 0x12a0, 0x12b1, 0x12c0, 0x12d1, 0x12e0, 0x12f1, 0x1300, 0x1311, 0x1320,
        0x1331, 0x1340, 0x1351, 0x1360, 0x1371, 0x1390, 0x13a1, 0x13b0, 0x13c1, 0x13d0, 0x13e1,
        0x13f0, 0x1401, 0x1410, 0x1421, 0x1430, 0x1441, 0x1450, 0x1461, 0x1470, 0x1481, 0x14a0,
        0x14b1, 0x14c0, 0x14d1, 0x14e0, 0x14f1, 0x1500, 0x1511, 0x1520, 0x1531, 0x1540, 0x1551,
        0x1560, 0x1571, 0x1580, 0x1591, 0x15a0, 0x15b1, 0x15c0, 0x15d1, 0x15e0, 0x15f1, 0x1600,
        0x1611, 0x1620, 0x1631, 0x1640, 0x1651, 0x1660, 0x1671, 0x1680, 0x1691, 0x16a0, 0x16b1,
        0x16c0, 0x16d1, 0x16e0, 0x16f1, 0x1700, 0x1711, 0x1720, 0x1731, 0x1740, 0x1751, 0x1760,
        0x1771, 0x1780, 0x17a1, 0x17b0, 0x17c1, 0x17d0, 0x17e1, 0x1810, 0x1831, 0x1840, 0x1851,
        0x1860, 0x1881, 0x1890, 0x18c1, 0x18e0, 0x1921, 0x1930, 0x1951, 0x1960, 0x1991, 0x19c0,
        0x19e1, 0x19f0, 0x1a11, 0x1a20, 0x1a31, 0x1a40, 0x1a51, 0x1a60, 0x1a81, 0x1a90, 0x1aa1,
        0x1ac0, 0x1ad1, 0x1ae0, 0x1b01, 0x1b10, 0x1b41, 0x1b50, 0x1b61, 0x1b70, 0x1b91, 0x1bb4,
        0x1bc0, 0x1bd1, 0x1c04, 0x1c40, 0x1c52, 0x1c61, 0x1c70, 0x1c82, 0x1c91, 0x1ca0, 0x1cb2,
        0x1cc1, 0x1cd0, 0x1ce1, 0x1cf0, 0x1d01, 0x1d10, 0x1d21, 0x1d30, 0x1d41, 0x1d50, 0x1d61,
        0x1d70, 0x1d81, 0x1d90, 0x1da1, 0x1db0, 0x1dc1, 0x1de0, 0x1df1, 0x1e00, 0x1e11, 0x1e20,
        0x1e31, 0x1e40, 0x1e51, 0x1e60, 0x1e71, 0x1e80, 0x1e91, 0x1ea0, 0x1eb1, 0x1ec0, 0x1ed1,
        0x1ee0, 0x1ef1, 0x1f10, 0x1f22, 0x1f31, 0x1f40, 0x1f51, 0x1f60, 0x1f91, 0x1fa0, 0x1fb1,
        0x1fc0, 0x1fd1, 0x1fe0, 0x1ff1, 0x2000, 0x2011, 0x2020, 0x2031, 0x2040, 0x2051, 0x2060,
        0x2071, 0x2080, 0x2091, 0x20a0, 0x20b1, 0x20c0, 0x20d1, 0x20e0, 0x20f1, 0x2100, 0x2111,
        0x2120, 0x2131, 0x2140, 0x2151, 0x2160, 0x2171, 0x2180, 0x2191, 0x21a0, 0x21b1, 0x21c0,
        0x21d1, 0x21e0, 0x21f1, 0x2200, 0x2211, 0x2220, 0x2231, 0x2240, 0x2251, 0x2260, 0x2271,
        0x2280, 0x2291, 0x22a0, 0x22b1, 0x22c0, 0x22d1, 0x22e0, 0x22f1, 0x2300, 0x2311, 0x2320,
        0x2331, 0x23a0, 0x23c1, 0x23d0, 0x23f1, 0x2410, 0x2421, 0x2430, 0x2471, 0x2480, 0x2491,
        0x24a0, 0x24b1, 0x24c0, 0x24d1, 0x24e0, 0x24f1, 0x2944, 0x2951, 0x2b03, 0x2c28, 0x2c63,
        0x2d28, 0x2e03, 0x2e58, 0x2ec3, 0x2ed8, 0x2ee3, 0x2ef8, 0x300b, 0x3700, 0x3711, 0x3720,
        0x3731, 0x3743, 0x3758, 0x3760, 0x3771, 0x378a, 0x37a3, 0x37b1, 0x37e7, 0x37f0, 0x380a,
        0x3848, 0x3860, 0x3877, 0x3880, 0x38ba, 0x38c0, 0x38da, 0x38e0, 0x3901, 0x3910, 0x3a2a,
        0x3a30, 0x3ac1, 0x3cf0, 0x3d01, 0x3d20, 0x3d51, 0x3d80, 0x3d91, 0x3da0, 0x3db1, 0x3dc0,
        0x3dd1, 0x3de0, 0x3df1, 0x3e00, 0x3e11, 0x3e20, 0x3e31, 0x3e40, 0x3e51, 0x3e60, 0x3e71,
        0x3e80, 0x3e91, 0x3ea0, 0x3eb1, 0x3ec0, 0x3ed1, 0x3ee0, 0x3ef1, 0x3f40, 0x3f51, 0x3f68,
        0x3f70, 0x3f81, 0x3f90, 0x3fb1, 0x3fd0, 0x4301, 0x4600, 0x4611, 0x4620, 0x4631, 0x4640,
        0x4651, 0x4660, 0x4671, 0x4680, 0x4691, 0x46a0, 0x46b1, 0x46c0, 0x46d1, 0x46e0, 0x46f1,
        0x4700, 0x4711, 0x4720, 0x4731, 0x4740, 0x4751, 0x4760, 0x4771, 0x4780, 0x4791, 0x47a0,
        0x47b1, 0x47c0, 0x47d1, 0x47e0, 0x47f1, 0x4800, 0x4811, 0x4828, 0x483b, 0x48a0, 0x48b1,
        0x48c0, 0x48d1, 0x48e0, 0x48f1, 0x4900, 0x4911, 0x4920, 0x4931, 0x4940, 0x4951, 0x4960,
        0x4971, 0x4980, 0x4991, 0x49a0, 0x49b1, 0x49c0, 0x49d1, 0x49e0, 0x49f1, 0x4a00, 0x4a11,
        0x4a20, 0x4a31, 0x4a40, 0x4a51, 0x4a60, 0x4a71, 0x4a80, 0x4a91, 0x4aa0, 0x4ab1, 0x4ac0,
        0x4ad1, 0x4ae0, 0x4af1, 0x4b00, 0x4b11, 0x4b20, 0x4b31, 0x4b40, 0x4b51, 0x4b60, 0x4b71,
        0x4b80, 0x4b91, 0x4ba0, 0x4bb1, 0x4bc0, 0x4bd1, 0x4be0, 0x4bf1, 0x4c00, 0x4c21, 0x4c30,
        0x4c41, 0x4c50, 0x4c61, 0x4c70, 0x4c81, 0x4c90, 0x4ca1, 0x4cb0, 0x4cc1, 0x4cd0, 0x4ce1,
        0x4d00, 0x4d11, 0x4d20, 0x4d31, 0x4d40, 0x4d51, 0x4d60, 0x4d71, 0x4d80, 0x4d91, 0x4da0,
        0x4db1, 0x4dc0, 0x4dd1, 0x4de0, 0x4df1, 0x4e00, 0x4e11, 0x4e20, 0x4e31, 0x4e40, 0x4e51,
        0x4e60, 0x4e71, 0x4e80, 0x4e91, 0x4ea0, 0x4eb1, 0x4ec0, 0x4ed1, 0x4ee0, 0x4ef1, 0x4f00,
        0x4f11, 0x4f20, 0x4f31, 0x4f40, 0x4f51, 0x4f60, 0x4f71, 0x4f80, 0x4f91, 0x4fa0, 0x4fb1,
        0x4fc0, 0x4fd1, 0x4fe0, 0x4ff1, 0x5000, 0x5011, 0x5020, 0x5031, 0x5040, 0x5051, 0x5060,
        0x5071, 0x5080, 0x5091, 0x50a0, 0x50b1, 0x50c0, 0x50d1, 0x50e0, 0x50f1, 0x5100, 0x5111,
        0x5120, 0x5131, 0x5140, 0x5151, 0x5160, 0x5171, 0x5180, 0x5191, 0x51a0, 0x51b1, 0x51c0,
        0x51d1, 0x51e0, 0x51f1, 0x5200, 0x5211, 0x5220, 0x5231, 0x5240, 0x5251, 0x5260, 0x5271,
        0x5280, 0x5291, 0x52a0, 0x52b1, 0x52c0, 0x52d1, 0x52e0, 0x52f1, 0x530a, 0x5310, 0x557a,
        0x5593, 0x55a7, 0x5601, 0x5897, 0x58ba, 0x58d8, 0x590a, 0x591b, 0x5be7, 0x5bfb, 0x5c07,
        0x5c1b, 0x5c37, 0x5c4b, 0x5c67, 0x5c7b, 0x5c8a, 0x5d04, 0x5eba, 0x5ef4, 0x5f37, 0x5f5a,
        0x6068, 0x6097, 0x60b8, 0x60c7, 0x60e8, 0x610b, 0x61b7, 0x61ca, 0x61d7, 0x6204, 0x6403,
        0x6414, 0x64bb, 0x6605, 0x66a7, 0x66e4, 0x670b, 0x6714, 0x6d47, 0x6d54, 0x6d6b, 0x6dda,
        0x6de8, 0x6dfb, 0x6e53, 0x6e7b, 0x6e98, 0x6eab, 0x6ee4, 0x6f05, 0x6fa4, 0x6fd8, 0x6ff4,
        0x7007, 0x70ea, 0x7104, 0x711b, 0x7124, 0x730b, 0x74ba, 0x74d4, 0x7a6b, 0x7b14, 0x7b2a,
        0x7c05, 0x7ca4, 0x7ebb, 0x7f43, 0x7f68, 0x7f77, 0x7fa3, 0x7fba, 0x7fdb, 0x7fe8, 0x8004,
        0x816b, 0x81a3, 0x81bb, 0x8243, 0x825b, 0x8283, 0x829b, 0x82ea, 0x8307, 0x83fa, 0x8404,
        0x859b, 0x85ca, 0x85e7, 0x85fa, 0x8604, 0x86ba, 0x8704, 0x8888, 0x8894, 0x88fa, 0x897b,
        0x8a04, 0x8c93, 0x8cab, 0x8e2a, 0x8e3b, 0x9044, 0x93ab, 0x93d4, 0x93eb, 0x9504, 0x951b,
        0x9584, 0x962b, 0x9647, 0x9665, 0x9707, 0x9713, 0x9724, 0x981b, 0x984a, 0x9854, 0x98da,
        0x98f4, 0x991a, 0x9934, 0x9a9a, 0x9aa4, 0x9b1a, 0x9b24, 0x9b3a, 0x9b64, 0x9baa, 0x9bcb,
        0x9bd4, 0x9beb, 0x9c5a, 0x9c7b, 0x9c9a, 0x9cbb, 0x9ce4, 0x9cfa, 0x9d7b, 0x9d8a, 0x9dc4,
        0x9dea, 0x9df4, 0x9e2b, 0x9e4a, 0x9e65, 0x9f04, 0x9f28, 0x9f46, 0x9fa8, 0x9fc4, 0x9fd7,
        0x9feb, 0x9ffa, 0xa01b, 0xa04a, 0xa054, 0xa0ba, 0xa0f4, 0xa11a, 0xa134, 0xa29a, 0xa2a4,
        0xa31a, 0xa324, 0xa34a, 0xa354, 0xa37a, 0xa384, 0xa3aa, 0xa3cb, 0xa3da, 0xa3eb, 0xa43a,
        0xa47b, 0xa49a, 0xa4bb, 0xa4ea, 0xa51b, 0xa52a, 0xa594, 0xa5da, 0xa5e4, 0xa5fa, 0xa665,
        0xa70b, 0xa724, 0xa75b, 0xa767, 0xa77a, 0xa81b, 0xa84a, 0xa854, 0xa8ea, 0xa8f4, 0xa92a,
        0xa934, 0xaa9a, 0xaaa4, 0xab1a, 0xab24, 0xab4a, 0xab54, 0xabaa, 0xabcb, 0xabd4, 0xabeb,
        0xac6a, 0xac7b, 0xacaa, 0xacbb, 0xacea, 0xad04, 0xad1a, 0xae04, 0xae2b, 0xae4a, 0xae65,
        0xaf07, 0xaf18, 0xaf2a, 0xaf94, 0xafab, 0xb00a, 0xb01b, 0xb04a, 0xb054, 0xb0da, 0xb0f4,
        0xb11a, 0xb134, 0xb29a, 0xb2a4, 0xb31a, 0xb324, 0xb34a, 0xb354, 0xb3aa, 0xb3cb, 0xb3d4,
        0xb3eb, 0xb45a, 0xb47b, 0xb49a, 0xb4bb, 0xb4ea, 0xb55b, 0xb58a, 0xb5c4, 0xb5ea, 0xb5f4,
        0xb62b, 0xb64a, 0xb665, 0xb708, 0xb714, 0xb726, 0xb78a, 0xb82b, 0xb834, 0xb84a, 0xb854,
        0xb8ba, 0xb8e4, 0xb91a, 0xb924, 0xb96a, 0xb994, 0xb9ba, 0xb9c4, 0xb9da, 0xb9e4, 0xba0a,
        0xba34, 0xba5a, 0xba84, 0xbaba, 0xbae4, 0xbbaa, 0xbbeb, 0xbc3a, 0xbc6b, 0xbc9a, 0xbcab,
        0xbcea, 0xbd04, 0xbd1a, 0xbd7b, 0xbd8a, 0xbe65, 0xbf06, 0xbf38, 0xbfba, 0xc00b, 0xc054,
        0xc0da, 0xc0e4, 0xc11a, 0xc124, 0xc29a, 0xc2a4, 0xc3aa, 0xc3cb, 0xc3d4, 0xc3eb, 0xc45a,
        0xc46b, 0xc49a, 0xc4ab, 0xc4ea, 0xc55b, 0xc57a, 0xc584, 0xc5ba, 0xc5d4, 0xc5ea, 0xc604,
        0xc62b, 0xc64a, 0xc665, 0xc70a, 0xc777, 0xc786, 0xc7f8, 0xc804, 0xc81b, 0xc847, 0xc854,
        0xc8da, 0xc8e4, 0xc91a, 0xc924, 0xca9a, 0xcaa4, 0xcb4a, 0xcb54, 0xcbaa, 0xcbcb, 0xcbd4,
        0xcbeb, 0xcc5a, 0xcc6b, 0xcc9a, 0xccab, 0xccea, 0xcd5b, 0xcd7a, 0xcdd4, 0xcdfa, 0xce04,
        0xce2b, 0xce4a, 0xce65, 0xcf0a, 0xcf14, 0xcf3b, 0xcf4a, 0xd00b, 0xd044, 0xd0da, 0xd0e4,
        0xd11a, 0xd124, 0xd3bb, 0xd3d4, 0xd3eb, 0xd45a, 0xd46b, 0xd49a, 0xd4ab, 0xd4e4, 0xd4f8,
        0xd50a, 0xd544, 0xd57b, 0xd586, 0xd5f4, 0xd62b, 0xd64a, 0xd665, 0xd706, 0xd798, 0xd7a4,
        0xd80a, 0xd81b, 0xd84a, 0xd854, 0xd97a, 0xd9a4, 0xdb2a, 0xdb34, 0xdbca, 0xdbd4, 0xdbea,
        0xdc04, 0xdc7a, 0xdcab, 0xdcba, 0xdcfb, 0xdd5a, 0xdd6b, 0xdd7a, 0xdd8b, 0xde0a, 0xde65,
        0xdf0a, 0xdf2b, 0xdf47, 0xdf5a, 0xe014, 0xe31b, 0xe324, 0xe34b, 0xe3ba, 0xe3f8, 0xe404,
        0xe463, 0xe47b, 0xe4f7, 0xe505, 0xe5a7, 0xe5ca, 0xe814, 0xe83a, 0xe844, 0xe85a, 0xe864,
        0xe8ba, 0xe8c4, 0xea4a, 0xea54, 0xea6a, 0xea74, 0xeb1b, 0xeb24, 0xeb4b, 0xebd4, 0xebea,
        0xec04, 0xec5a, 0xec63, 0xec7a, 0xec8b, 0xecfa, 0xed05, 0xedaa, 0xedc4, 0xee0a, 0xf004,
        0xf018, 0xf047, 0xf138, 0xf147, 0xf158, 0xf18b, 0xf1a8, 0xf205, 0xf2a6, 0xf348, 0xf35b,
        0xf368, 0xf37b, 0xf388, 0xf39b, 0xf3a7, 0xf3eb, 0xf404, 0xf48a, 0xf494, 0xf6da, 0xf71b,
        0xf857, 0xf86b, 0xf884, 0xf8db, 0xf98a, 0xf99b, 0xfbda, 0xfbe8, 0xfc6b, 0xfc78, 0xfcda,
        0xfce8, 0xfd07, 0xfd58, 0xfd97, 0xfdba, 0x10004, 0x102bb, 0x103f4, 0x10405, 0x104a7, 0x10504,
        0x1056b, 0x105a4, 0x105eb, 0x10614, 0x1062b, 0x10654, 0x1067b, 0x106e4, 0x1071b, 0x10754, 0x1082b,
        0x108e4, 0x108fb, 0x10905, 0x109ab, 0x109e8, 0x10a00, 0x10c6a, 0x10c70, 0x10c8a, 0x10cd0, 0x10cea,
        0x10d01, 0x10fb7, 0x10fc3, 0x10fd1, 0x11004, 0x1249a, 0x124a4, 0x124ea, 0x12504, 0x1257a, 0x12584,
        0x1259a, 0x125a4, 0x125ea, 0x12604, 0x1289a, 0x128a4, 0x128ea, 0x12904, 0x12b1a, 0x12b24, 0x12b6a,
        0x12b84, 0x12bfa, 0x12c04, 0x12c1a, 0x12c24, 0x12c6a, 0x12c84, 0x12d7a, 0x12d84, 0x1311a, 0x13124,
        0x1316a, 0x13184, 0x135ba, 0x135db, 0x13607, 0x13696, 0x137da, 0x13804, 0x13908, 0x139aa, 0x13a00,
        0x13f6a, 0x13f81, 0x13fea, 0x14007, 0x14014, 0x166d8, 0x166e7, 0x166f4, 0x16809, 0x16814, 0x169b7,
        0x169da, 0x16a04, 0x16eb7, 0x16ee6, 0x16f14, 0x16f9a, 0x17004, 0x1712b, 0x1716a, 0x171f4, 0x1732b,
        0x17357, 0x1737a, 0x17404, 0x1752b, 0x1754a, 0x17604, 0x176da, 0x176e4, 0x1771a, 0x1772b, 0x1774a,
        0x17804, 0x17b4b, 0x17d47, 0x17d73, 0x17d87, 0x17db8, 0x17dc4, 0x17ddb, 0x17dea, 0x17e05, 0x17eaa,
        0x17f06, 0x17faa, 0x18007, 0x180bb, 0x180ea, 0x180fb, 0x18105, 0x181aa, 0x18204, 0x18433, 0x18444,
        0x1879a, 0x18804, 0x1885b, 0x18874, 0x18a9b, 0x18aa4, 0x18aba, 0x18b04, 0x18f6a, 0x19004, 0x191fa,
        0x1920b, 0x192ca, 0x1930b, 0x193ca, 0x19408, 0x1941a, 0x19447, 0x19465, 0x19504, 0x196ea, 0x19704,
        0x1975a, 0x19804, 0x19aca, 0x19b04, 0x19caa, 0x19d05, 0x19da6, 0x19dba, 0x19de8, 0x1a004, 0x1a17b,
        0x1a1ca, 0x1a1e7, 0x1a204, 0x1a55b, 0x1a5fa, 0x1a60b, 0x1a7da, 0x1a7fb, 0x1a805, 0x1a8aa, 0x1a905,
        0x1a9aa, 0x1aa07, 0x1aa73, 0x1aa87, 0x1aaea, 0x1ab0b, 0x1acfa, 0x1b00b, 0x1b054, 0x1b34b, 0x1b454,
        0x1b4da, 0x1b4e7, 0x1b505, 0x1b5a7, 0x1b618, 0x1b6bb, 0x1b748, 0x1b7d7, 0x1b80b, 0x1b834, 0x1ba1b,
        0x1bae4, 0x1bb05, 0x1bba4, 0x1be6b, 0x1bf4a, 0x1bfc7, 0x1c004, 0x1c24b, 0x1c38a, 0x1c3b7, 0x1c405,
        0x1c4aa, 0x1c4d4, 0x1c505, 0x1c5a4, 0x1c783, 0x1c7e7, 0x1c801, 0x1c890, 0x1c8a1, 0x1c8ba, 0x1c900,
        0x1cbba, 0x1cbd0, 0x1cc07, 0x1cc8a, 0x1cd0b, 0x1cd37, 0x1cd4b, 0x1ce94, 0x1cedb, 0x1cee4, 0x1cf4b,
        0x1cf54, 0x1cf7b, 0x1cfa4, 0x1cfba, 0x1d001, 0x1d2c3, 0x1d6b1, 0x1d783, 0x1d791, 0x1d9b3, 0x1dc0b,
        0x1e000, 0x1e011, 0x1e020, 0x1e031, 0x1e040, 0x1e051, 0x1e060, 0x1e071, 0x1e080, 0x1e091, 0x1e0a0,
        0x1e0b1, 0x1e0c0, 0x1e0d1, 0x1e0e0, 0x1e0f1, 0x1e100, 0x1e111, 0x1e120, 0x1e131, 0x1e140, 0x1e151,
        0x1e160, 0x1e171, 0x1e180, 0x1e191, 0x1e1a0, 0x1e1b1, 0x1e1c0, 0x1e1d1, 0x1e1e0, 0x1e1f1, 0x1e200,
        0x1e211, 0x1e220, 0x1e231, 0x1e240, 0x1e251, 0x1e260, 0x1e271, 0x1e280, 0x1e291, 0x1e2a0, 0x1e2b1,
        0x1e2c0, 0x1e2d1, 0x1e2e0, 0x1e2f1, 0x1e300, 0x1e311, 0x1e320, 0x1e331, 0x1e340, 0x1e351, 0x1e360,
        0x1e371, 0x1e380, 0x1e391, 0x1e3a0, 0x1e3b1, 0x1e3c0, 0x1e3d1, 0x1e3e0, 0x1e3f1, 0x1e400, 0x1e411,
        0x1e420, 0x1e431, 0x1e440, 0x1e451, 0x1e460, 0x1e471, 0x1e480, 0x1e491, 0x1e4a0, 0x1e4b1, 0x1e4c0,
        0x1e4d1, 0x1e4e0, 0x1e4f1, 0x1e500, 0x1e511, 0x1e520, 0x1e531, 0x1e540, 0x1e551, 0x1e560, 0x1e571,
        0x1e580, 0x1e591, 0x1e5a0, 0x1e5b1, 0x1e5c0, 0x1e5d1, 0x1e5e0, 0x1e5f1, 0x1e600, 0x1e611, 0x1e620,
        0x1e631, 0x1e640, 0x1e651, 0x1e660, 0x1e671, 0x1e680, 0x1e691, 0x1e6a0, 0x1e6b1, 0x1e6c0, 0x1e6d1,
        0x1e6e0, 0x1e6f1, 0x1e700, 0x1e711, 0x1e720, 0x1e731, 0x1e740, 0x1e751, 0x1e760, 0x1e771, 0x1e780,
        0x1e791, 0x1e7a0, 0x1e7b1, 0x1e7c0, 0x1e7d1, 0x1e7e0, 0x1e7f1, 0x1e800, 0x1e811, 0x1e820, 0x1e831,
        0x1e840, 0x1e851, 0x1e860, 0x1e871, 0x1e880, 0x1e891, 0x1e8a0, 0x1e8b1, 0x1e8c0, 0x1e8d1, 0x1e8e0,
        0x1e8f1, 0x1e900, 0x1e911, 0x1e920, 0x1e931, 0x1e940, 0x1e951, 0x1e9e0, 0x1e9f1, 0x1ea00, 0x1ea11,
        0x1ea20, 0x1ea31, 0x1ea40, 0x1ea51, 0x1ea60, 0x1ea71, 0x1ea80, 0x1ea91, 0x1eaa0, 0x1eab1, 0x1eac0,
        0x1ead1, 0x1eae0, 0x1eaf1, 0x1eb00, 0x1eb11, 0x1eb20, 0x1eb31, 0x1eb40, 0x1eb51, 0x1eb60, 0x1eb71,
        0x1eb80, 0x1eb91, 0x1eba0, 0x1ebb1, 0x1ebc0, 0x1ebd1, 0x1ebe0, 0x1ebf1, 0x1ec00, 0x1ec11, 0x1ec20,
        0x1ec31, 0x1ec40, 0x1ec51, 0x1ec60, 0x1ec71, 0x1ec80, 0x1ec91, 0x1eca0, 0x1ecb1, 0x1ecc0, 0x1ecd1,
        0x1ece0, 0x1ecf1, 0x1ed00, 0x1ed11, 0x1ed20, 0x1ed31, 0x1ed40, 0x1ed51, 0x1ed60, 0x1ed71, 0x1ed80,
        0x1ed91, 0x1eda0, 0x1edb1, 0x1edc0, 0x1edd1, 0x1ede0, 0x1edf1, 0x1ee00, 0x1ee11, 0x1ee20, 0x1ee31,
        0x1ee40, 0x1ee51, 0x1ee60, 0x1ee71, 0x1ee80, 0x1ee91, 0x1eea0, 0x1eeb1, 0x1eec0, 0x1eed1, 0x1eee0,
        0x1eef1, 0x1ef00, 0x1ef11, 0x1ef20, 0x1ef31, 0x1ef40, 0x1ef51, 0x1ef60, 0x1ef71, 0x1ef80, 0x1ef91,
        0x1efa0, 0x1efb1, 0x1efc0, 0x1efd1, 0x1efe0, 0x1eff1, 0x1f080, 0x1f101, 0x1f16a, 0x1f180, 0x1f1ea,
        0x1f201, 0x1f280, 0x1f301, 0x1f380, 0x1f401, 0x1f46a, 0x1f480, 0x1f4ea, 0x1f501, 0x1f58a, 0x1f590,
        0x1f5aa, 0x1f5b0, 0x1f5ca, 0x1f5d0, 0x1f5ea, 0x1f5f0, 0x1f601, 0x1f680, 0x1f701, 0x1f7ea, 0x1f801,
        0x1f882, 0x1f901, 0x1f982, 0x1fa01, 0x1fa82, 0x1fb01, 0x1fb5a, 0x1fb61, 0x1fb80, 0x1fbc2, 0x1fbd8,
        0x1fbe1, 0x1fbf8, 0x1fc21, 0x1fc5a, 0x1fc61, 0x1fc80, 0x1fcc2, 0x1fcd8, 0x1fd01, 0x1fd4a, 0x1fd61,
        0x1fd80, 0x1fdca, 0x1fdd8, 0x1fe01, 0x1fe80, 0x1fed8, 0x1ff0a, 0x1ff21, 0x1ff5a, 0x1ff61, 0x1ff80,
        0x1ffc2, 0x1ffd8, 0x1fffa, 0x20009, 0x200ba, 0x20107, 0x20289, 0x202aa, 0x202f9, 0x20307, 0x20448,
        0x20457, 0x20528, 0x20537, 0x205f9, 0x2060a, 0x20706, 0x20713, 0x2072a, 0x20746, 0x207a8, 0x207d7,
        0x207f3, 0x20806, 0x208a8, 0x208d7, 0x208fa, 0x20903, 0x209da, 0x20a08, 0x20c1a, 0x20d0b, 0x20f1a,
        0x21008, 0x21020, 0x21038, 0x21070, 0x21088, 0x210a1, 0x210b0, 0x210e1, 0x21100, 0x21131, 0x21148,
        0x21150, 0x21168, 0x21190, 0x211e8, 0x21240, 0x21258, 0x21260, 0x21278, 0x21280, 0x21298, 0x212a0,
        0x212e8, 0x212f1, 0x21300, 0x21341, 0x21354, 0x21391, 0x213a8, 0x213c1, 0x213e0, 0x21408, 0x21450,
        0x21461, 0x214a8, 0x214e1, 0x214f8, 0x21506, 0x21830, 0x21841, 0x21856, 0x218a8, 0x218ca, 0x21908,
        0x23087, 0x230c8, 0x23297, 0x232b8, 0x242aa, 0x24408, 0x244ba, 0x24606, 0x249c8, 0x24ea6, 0x25008,
        0x27687, 0x27766, 0x27948, 0x27c57, 0x27c78, 0x27e67, 0x27f08, 0x29837, 0x29998, 0x29d87, 0x29dc8,
        0x29fc7, 0x29fe8, 0x2b74a, 0x2b768, 0x2b96a, 0x2b978, 0x2c000, 0x2c301, 0x2c600, 0x2c611, 0x2c620,
        0x2c651, 0x2c670, 0x2c681, 0x2c690, 0x2c6a1, 0x2c6b0, 0x2c6c1, 0x2c6d0, 0x2c711, 0x2c720, 0x2c731,
        0x2c750, 0x2c761, 0x2c7c3, 0x2c7e0, 0x2c811, 0x2c820, 0x2c831, 0x2c840, 0x2c851, 0x2c860, 0x2c871,
        0x2c880, 0x2c891, 0x2c8a0, 0x2c8b1, 0x2c8c0, 0x2c8d1, 0x2c8e0, 0x2c8f1, 0x2c900, 0x2c911, 0x2c920,
        0x2c931, 0x2c940, 0x2c951, 0x2c960, 0x2c971, 0x2c980, 0x2c991, 0x2c9a0, 0x2c9b1, 0x2c9c0, 0x2c9d1,
        0x2c9e0, 0x2c9f1, 0x2ca00, 0x2ca11, 0x2ca20, 0x2ca31, 0x2ca40, 0x2ca51, 0x2ca60, 0x2ca71, 0x2ca80,
        0x2ca91, 0x2caa0, 0x2cab1, 0x2cac0, 0x2cad1, 0x2cae0, 0x2caf1, 0x2cb00, 0x2cb11, 0x2cb20, 0x2cb31,
        0x2cb40, 0x2cb51, 0x2cb60, 0x2cb71, 0x2cb80, 0x2cb91, 0x2cba0, 0x2cbb1, 0x2cbc0, 0x2cbd1, 0x2cbe0,
        0x2cbf1, 0x2cc00, 0x2cc11, 0x2cc20, 0x2cc31, 0x2cc40, 0x2cc51, 0x2cc60, 0x2cc71, 0x2cc80, 0x2cc91,
        0x2cca0, 0x2ccb1, 0x2ccc0, 0x2ccd1, 0x2cce0, 0x2ccf1, 0x2cd00, 0x2cd11, 0x2cd20, 0x2cd31, 0x2cd40,
        0x2cd51, 0x2cd60, 0x2cd71, 0x2cd80, 0x2cd91, 0x2cda0, 0x2cdb1, 0x2cdc0, 0x2cdd1, 0x2cde0, 0x2cdf1,
        0x2ce00, 0x2ce11, 0x2ce20, 0x2ce31, 0x2ce58, 0x2ceb0, 0x2cec1, 0x2ced0, 0x2cee1, 0x2cefb, 0x2cf20,
        0x2cf31, 0x2cf4a, 0x2cf97, 0x2cfd6, 0x2cfe7, 0x2d001, 0x2d26a, 0x2d271, 0x2d28a, 0x2d2d1, 0x2d2ea,
        0x2d304, 0x2d68a, 0x2d6f3, 0x2d707, 0x2d71a, 0x2d7fb, 0x2d804, 0x2d97a, 0x2da04, 0x2da7a, 0x2da84,
        0x2dafa, 0x2db04, 0x2db7a, 0x2db84, 0x2dbfa, 0x2dc04, 0x2dc7a, 0x2dc84, 0x2dcfa, 0x2dd04, 0x2dd7a,
        0x2dd84, 0x2ddfa, 0x2de0b, 0x2e007, 0x2e2f3, 0x2e307, 0x2e508, 0x2e527, 0x2e5ea, 0x2e808, 0x2e9aa,
        0x2e9b8, 0x2ef4a, 0x2f008, 0x2fd6a, 0x2ff08, 0x30009, 0x30017, 0x30048, 0x30053, 0x30064, 0x30076,
        0x30087, 0x30128, 0x30147, 0x30208, 0x30216, 0x302ab, 0x30307, 0x30313, 0x30368, 0x30386, 0x303b3,
        0x303c4, 0x303d7, 0x303e8, 0x3040a, 0x30414, 0x3097a, 0x3099b, 0x309b8, 0x309d3, 0x309f4, 0x30a07,
        0x30a14, 0x30fb7, 0x30fc3, 0x30ff4, 0x3100a, 0x31054, 0x3130a, 0x31314, 0x318fa, 0x31908, 0x31926,
        0x31968, 0x31a04, 0x31c08, 0x31e6a, 0x31ef8, 0x31f04, 0x32008, 0x321fa, 0x32206, 0x322a8, 0x32486,
        0x32508, 0x32516, 0x32608, 0x32806, 0x328a8, 0x32b16, 0x32c08, 0x34004, 0x4dc08, 0x4e004, 0xa0153,
        0xa0164, 0xa48da, 0xa4908, 0xa4c7a, 0xa4d04, 0xa4f83, 0xa4fe7, 0xa5004, 0xa60c3, 0xa60d7, 0xa6104,
        0xa6205, 0xa62a4, 0xa62ca, 0xa6400, 0xa6411, 0xa6420, 0xa6431, 0xa6440, 0xa6451, 0xa6460, 0xa6471,
        0xa6480, 0xa6491, 0xa64a0, 0xa64b1, 0xa64c0, 0xa64d1, 0xa64e0, 0xa64f1, 0xa6500, 0xa6511, 0xa6520,
        0xa6531, 0xa6540, 0xa6551, 0xa6560, 0xa6571, 0xa6580, 0xa6591, 0xa65a0, 0xa65b1, 0xa65c0, 0xa65d1,
        0xa65e0, 0xa65f1, 0xa6600, 0xa6611, 0xa6620, 0xa6631, 0xa6640, 0xa6651, 0xa6660, 0xa6671, 0xa6680,
        0xa6691, 0xa66a0, 0xa66b1, 0xa66c0, 0xa66d1, 0xa66e4, 0xa66fb, 0xa6737, 0xa674b, 0xa67e7, 0xa67f3,
        0xa6800, 0xa6811, 0xa6820, 0xa6831, 0xa6840, 0xa6851, 0xa6860, 0xa6871, 0xa6880, 0xa6891, 0xa68a0,
        0xa68b1, 0xa68c0, 0xa68d1, 0xa68e0, 0xa68f1, 0xa6900, 0xa6911, 0xa6920, 0xa6931, 0xa6940, 0xa6951,
        0xa6960, 0xa6971, 0xa6980, 0xa6991, 0xa69a0, 0xa69b1, 0xa69c3, 0xa69eb, 0xa6a04, 0xa6e66, 0xa6f0b,
        0xa6f27, 0xa6f8a, 0xa7008, 0xa7173, 0xa7208, 0xa7220, 0xa7231, 0xa7240, 0xa7251, 0xa7260, 0xa7271,
        0xa7280, 0xa7291, 0xa72a0, 0xa72b1, 0xa72c0, 0xa72d1, 0xa72e0, 0xa72f1, 0xa7320, 0xa7331, 0xa7340,
        0xa7351, 0xa7360, 0xa7371, 0xa7380, 0xa7391, 0xa73a0, 0xa73b1, 0xa73c0, 0xa73d1, 0xa73e0, 0xa73f1,
        0xa7400, 0xa7411, 0xa7420, 0xa7431, 0xa7440, 0xa7451, 0xa7460, 0xa7471, 0xa7480, 0xa7491, 0xa74a0,
        0xa74b1, 0xa74c0, 0xa74d1, 0xa74e0, 0xa74f1, 0xa7500, 0xa7511, 0xa7520, 0xa7531, 0xa7540, 0xa7551,
        0xa7560, 0xa7571, 0xa7580, 0xa7591, 0xa75a0, 0xa75b1, 0xa75c0, 0xa75d1, 0xa75e0, 0xa75f1, 0xa7600,
        0xa7611, 0xa7620, 0xa7631, 0xa7640, 0xa7651, 0xa7660, 0xa7671, 0xa7680, 0xa7691, 0xa76a0, 0xa76b1,
        0xa76c0, 0xa76d1, 0xa76e0, 0xa76f1, 0xa7703, 0xa7711, 0xa7790, 0xa77a1, 0xa77b0, 0xa77c1, 0xa77d0,
        0xa77f1, 0xa7800, 0xa7811, 0xa7820, 0xa7831, 0xa7840, 0xa7851, 0xa7860, 0xa7871, 0xa7883, 0xa7898,
        0xa78b0, 0xa78c1, 0xa78d0, 0xa78e1, 0xa78f4, 0xa7900, 0xa7911, 0xa7920, 0xa7931, 0xa7960, 0xa7971,
        0xa7980, 0xa7991, 0xa79a0, 0xa79b1, 0xa79c0, 0xa79d1, 0xa79e0, 0xa79f1, 0xa7a00, 0xa7a11, 0xa7a20,
        0xa7a31, 0xa7a40, 0xa7a51, 0xa7a60, 0xa7a71, 0xa7a80, 0xa7a91, 0xa7aa0, 0xa7af1, 0xa7b00, 0xa7b51,
        0xa7b60, 0xa7b71, 0xa7b80, 0xa7b91, 0xa7ba0, 0xa7bb1, 0xa7bc0, 0xa7bd1, 0xa7be0, 0xa7bf1, 0xa7c00,
        0xa7c11, 0xa7c20, 0xa7c31, 0xa7c40, 0xa7c81, 0xa7c90, 0xa7ca1, 0xa7cb0, 0xa7cd1, 0xa7cea, 0xa7d00,
        0xa7d11, 0xa7d2a, 0xa7d31, 0xa7d4a, 0xa7d51, 0xa7d60, 0xa7d71, 0xa7d80, 0xa7d91, 0xa7da0, 0xa7db1,
        0xa7dc0, 0xa7dda, 0xa7f23, 0xa7f50, 0xa7f61, 0xa7f74, 0xa7f83, 0xa7fa1, 0xa7fb4, 0xa802b, 0xa8034,
        0xa806b, 0xa8074, 0xa80bb, 0xa80c4, 0xa823b, 0xa8288, 0xa82cb, 0xa82da, 0xa8306, 0xa8368, 0xa83aa,
        0xa8404, 0xa8747, 0xa878a, 0xa880b, 0xa8824, 0xa8b4b, 0xa8c6a, 0xa8ce7, 0xa8d05, 0xa8daa, 0xa8e0b,
        0xa8f24, 0xa8f87, 0xa8fb4, 0xa8fc7, 0xa8fd4, 0xa8ffb, 0xa9005, 0xa90a4, 0xa926b, 0xa92e7, 0xa9304,
        0xa947b, 0xa954a, 0xa95f7, 0xa9604, 0xa97da, 0xa980b, 0xa9844, 0xa9b3b, 0xa9c17, 0xa9cea, 0xa9cf3,
        0xa9d05, 0xa9daa, 0xa9de7, 0xa9e04, 0xa9e5b, 0xa9e63, 0xa9e74, 0xa9f05, 0xa9fa4, 0xa9ffa, 0xaa004,
        0xaa29b, 0xaa37a, 0xaa404, 0xaa43b, 0xaa444, 0xaa4cb, 0xaa4ea, 0xaa505, 0xaa5aa, 0xaa5c7, 0xaa604,
        0xaa703, 0xaa714, 0xaa778, 0xaa7a4, 0xaa7bb, 0xaa7e4, 0xaab0b, 0xaab14, 0xaab2b, 0xaab54, 0xaab7b,
        0xaab94, 0xaabeb, 0xaac04, 0xaac1b, 0xaac24, 0xaac3a, 0xaadb4, 0xaadd3, 0xaade7, 0xaae04, 0xaaebb,
        0xaaf07, 0xaaf24, 0xaaf33, 0xaaf5b, 0xaaf7a, 0xab014, 0xab07a, 0xab094, 0xab0fa, 0xab114, 0xab17a,
        0xab204, 0xab27a, 0xab284, 0xab2fa, 0xab301, 0xab5b8, 0xab5c3, 0xab601, 0xab693, 0xab6a8, 0xab6ca,
        0xab701, 0xabc04, 0xabe3b, 0xabeb7, 0xabecb, 0xabeea, 0xabf05, 0xabfaa, 0xac004, 0xd7a4a, 0xd7b04,
        0xd7c7a, 0xd7cb4, 0xd7fca, 0xf9004, 0xfa6ea, 0xfa704, 0xfadaa, 0xfb001, 0xfb07a, 0xfb131, 0xfb18a,
        0xfb1d4, 0xfb1eb, 0xfb1f4, 0xfb298, 0xfb2a4, 0xfb37a, 0xfb384, 0xfb3da, 0xfb3e4, 0xfb3fa, 0xfb404,
        0xfb42a, 0xfb434, 0xfb45a, 0xfb464, 0xfbb28, 0xfbc3a, 0xfbd34, 0xfd3e7, 0xfd408, 0xfd504, 0xfd90a,
        0xfd924, 0xfdc8a, 0xfdcf8, 0xfdd0a, 0xfdf04, 0xfdfc8, 0xfe00b, 0xfe107, 0xfe1aa, 0xfe20b, 0xfe307,
        0xfe53a, 0xfe547, 0xfe628, 0xfe637, 0xfe648, 0xfe67a, 0xfe687, 0xfe698, 0xfe6a7, 0xfe6ca, 0xfe704,
        0xfe75a, 0xfe764, 0xfefda, 0xff017, 0xff048, 0xff057, 0xff0b8, 0xff0c7, 0xff105, 0xff1a7, 0xff1c8,
        0xff1f7, 0xff210, 0xff3b7, 0xff3e8, 0xff3f7, 0xff408, 0xff411, 0xff5b7, 0xff5c8, 0xff5d7, 0xff5e8,
        0xff5f7, 0xff664, 0xff703, 0xff714, 0xff9e3, 0xffa04, 0xffbfa, 0xffc24, 0xffc8a, 0xffca4, 0xffd0a,
        0xffd24, 0xffd8a, 0xffda4, 0xffdda, 0xffe08, 0xffe7a, 0xffe88, 0xffefa, 0xfffc8, 0xfffea, 0x100004,
        0x1000ca, 0x1000d4, 0x10027a, 0x100284, 0x1003ba, 0x1003c4, 0x1003ea, 0x1003f4, 0x1004ea, 0x100504, 0x1005ea,
        0x100804, 0x100fba, 0x101007, 0x10103a, 0x101076, 0x10134a, 0x101378, 0x101406, 0x101798, 0x1018a6, 0x1018c8,
        0x1018fa, 0x101908, 0x1019da, 0x101a08, 0x101a1a, 0x101d08, 0x101fdb, 0x101fea, 0x102804, 0x1029da, 0x102a04,
        0x102d1a, 0x102e0b, 0x102e16, 0x102fca, 0x103004, 0x103206, 0x10324a, 0x1032d4, 0x103416, 0x103424, 0x1034a6,
        0x1034ba, 0x103504, 0x10376b, 0x1037ba, 0x103804, 0x1039ea, 0x1039f7, 0x103a04, 0x103c4a, 0x103c84, 0x103d07,
        0x103d16, 0x103d6a, 0x104000, 0x104281, 0x104504, 0x1049ea, 0x104a05, 0x104aaa, 0x104b00, 0x104d4a, 0x104d81,
        0x104fca, 0x105004, 0x10528a, 0x105304, 0x10564a, 0x1056f7, 0x105700, 0x1057ba, 0x1057c0, 0x1058ba, 0x1058c0,
        0x10593a, 0x105940, 0x10596a, 0x105971, 0x105a2a, 0x105a31, 0x105b2a, 0x105b31, 0x105baa, 0x105bb1, 0x105bda,
        0x105c04, 0x105f4a, 0x106004, 0x10737a, 0x107404, 0x10756a, 0x107604, 0x10768a, 0x107803, 0x10786a, 0x107873,
        0x107b1a, 0x107b23, 0x107bba, 0x108004, 0x10806a, 0x108084, 0x10809a, 0x1080a4, 0x10836a, 0x108374, 0x10839a,
        0x1083c4, 0x1083da, 0x1083f4, 0x10856a, 0x108577, 0x108586, 0x108604, 0x108778, 0x108796, 0x108804, 0x1089fa,
        0x108a76, 0x108b0a, 0x108e04, 0x108f3a, 0x108f44, 0x108f6a, 0x108fb6, 0x109004, 0x109166, 0x1091ca, 0x1091f7,
        0x109204, 0x1093aa, 0x1093f7, 0x10940a, 0x109804, 0x109b8a, 0x109bc6, 0x109be4, 0x109c06, 0x109d0a, 0x109d26,
        0x10a004, 0x10a01b, 0x10a04a, 0x10a05b, 0x10a07a, 0x10a0cb, 0x10a104, 0x10a14a, 0x10a154, 0x10a18a, 0x10a194,
        0x10a36a, 0x10a38b, 0x10a3ba, 0x10a3fb, 0x10a406, 0x10a49a, 0x10a507, 0x10a59a, 0x10a604, 0x10a7d6, 0x10a7f7,
        0x10a804, 0x10a9d6, 0x10aa0a, 0x10ac04, 0x10ac88, 0x10ac94, 0x10ae5b, 0x10ae7a, 0x10aeb6, 0x10af07, 0x10af7a,
        0x10b004, 0x10b36a, 0x10b397, 0x10b404, 0x10b56a, 0x10b586, 0x10b604, 0x10b73a, 0x10b786, 0x10b804, 0x10b92a,
        0x10b997, 0x10b9da, 0x10ba96, 0x10bb0a, 0x10c004, 0x10c49a, 0x10c800, 0x10cb3a, 0x10cc01, 0x10cf3a, 0x10cfa6,
        0x10d004, 0x10d24b, 0x10d28a, 0x10d305, 0x10d3aa, 0x10d405, 0x10d4a4, 0x10d4e3, 0x10d4f4, 0x10d500, 0x10d66a,
        0x10d69b, 0x10d6e7, 0x10d6f3, 0x10d701, 0x10d86a, 0x10d8e8, 0x10d90a, 0x10e606, 0x10e7fa, 0x10e804, 0x10eaaa,
        0x10eabb, 0x10ead7, 0x10eaea, 0x10eb04, 0x10eb2a, 0x10ec24, 0x10ec5a, 0x10efcb, 0x10f004, 0x10f1d6, 0x10f274,
        0x10f28a, 0x10f304, 0x10f46b, 0x10f516, 0x10f557, 0x10f5aa, 0x10f704, 0x10f82b, 0x10f867, 0x10f8aa, 0x10fb04,
        0x10fc56, 0x10fcca, 0x10fe04, 0x10ff7a, 0x11000b, 0x110034, 0x11038b, 0x110477, 0x1104ea, 0x110526, 0x110665,
        0x11070b, 0x110714, 0x11073b, 0x110754, 0x11076a, 0x1107fb, 0x110834, 0x110b0b, 0x110bb7, 0x110bda, 0x110be7,
        0x110c2b, 0x110c3a, 0x110d04, 0x110e9a, 0x110f05, 0x110faa, 0x11100b, 0x111034, 0x11127b, 0x11135a, 0x111365,
        0x111407, 0x111444, 0x11145b, 0x111474, 0x11148a, 0x111504, 0x11173b, 0x111747, 0x111764, 0x11177a, 0x11180b,
        0x111834, 0x111b3b, 0x111c14, 0x111c57, 0x111c9b, 0x111cd7, 0x111ceb, 0x111d05, 0x111da4, 0x111db7, 0x111dc4,
        0x111dd7, 0x111e0a, 0x111e16, 0x111f5a, 0x112004, 0x11212a, 0x112134, 0x1122cb, 0x112387, 0x1123eb, 0x1123f4,
        0x11241b, 0x11242a, 0x112804, 0x11287a, 0x112884, 0x11289a, 0x1128a4, 0x1128ea, 0x1128f4, 0x1129ea, 0x1129f4,
        0x112a97, 0x112aaa, 0x112b04, 0x112dfb, 0x112eba, 0x112f05, 0x112faa, 0x11300b, 0x11304a, 0x113054, 0x1130da,
        0x1130f4, 0x11311a, 0x113134, 0x11329a, 0x1132a4, 0x11331a, 0x113324, 0x11334a, 0x113354, 0x1133aa, 0x1133bb,
        0x1133d4, 0x1133eb, 0x11345a, 0x11347b, 0x11349a, 0x1134bb, 0x1134ea, 0x113504, 0x11351a, 0x11357b, 0x11358a,
        0x1135d4, 0x11362b, 0x11364a, 0x11366b, 0x1136da, 0x11370b, 0x11375a, 0x113804, 0x1138aa, 0x1138b4, 0x1138ca,
        0x1138e4, 0x1138fa, 0x113904, 0x113b6a, 0x113b74, 0x113b8b, 0x113c1a, 0x113c2b, 0x113c3a, 0x113c5b, 0x113c6a,
        0x113c7b, 0x113cba, 0x113ccb, 0x113d14, 0x113d2b, 0x113d34, 0x113d47, 0x113d6a, 0x113d77, 0x113d9a, 0x113e1b,
        0x113e3a, 0x114004, 0x11435b, 0x114474, 0x1144b7, 0x114505, 0x1145a7, 0x1145ca, 0x1145d7, 0x1145eb, 0x1145f4,
        0x11462a, 0x114804, 0x114b0b, 0x114c44, 0x114c67, 0x114c74, 0x114c8a, 0x114d05, 0x114daa, 0x115804, 0x115afb,
        0x115b6a, 0x115b8b, 0x115c17, 0x115d84, 0x115dcb, 0x115dea, 0x116004, 0x11630b, 0x116417, 0x116444, 0x11645a,
        0x116505, 0x1165aa, 0x116607, 0x1166da, 0x116804, 0x116abb, 0x116b84, 0x116b97, 0x116baa, 0x116c05, 0x116caa,
        0x116d05, 0x116e4a, 0x117004, 0x1171ba, 0x1171db, 0x1172ca, 0x117305, 0x1173a6, 0x1173c7, 0x1173f8, 0x117404,
        0x11747a, 0x118004, 0x1182cb, 0x1183b7, 0x1183ca, 0x118a00, 0x118c01, 0x118e05, 0x118ea6, 0x118f3a, 0x118ff4,
        0x11907a, 0x119094, 0x1190aa, 0x1190c4, 0x11914a, 0x119154, 0x11917a, 0x119184, 0x11930b, 0x11936a, 0x11937b,
        0x11939a, 0x1193bb, 0x1193f4, 0x11940b, 0x119414, 0x11942b, 0x119447, 0x11947a, 0x119505, 0x1195aa, 0x119a04,
        0x119a8a, 0x119aa4, 0x119d1b, 0x119d8a, 0x119dab, 0x119e14, 0x119e27, 0x119e34, 0x119e4b, 0x119e5a, 0x11a004,
        0x11a01b, 0x11a0b4, 0x11a33b, 0x11a3a4, 0x11a3bb, 0x11a3f7, 0x11a47b, 0x11a48a, 0x11a504, 0x11a51b, 0x11a5c4,
        0x11a8ab, 0x11a9a7, 0x11a9d4, 0x11a9e7, 0x11aa3a, 0x11ab04, 0x11af9a, 0x11b007, 0x11b0aa, 0x11bc04, 0x11be17,
        0x11be2a, 0x11bf05, 0x11bfaa, 0x11c004, 0x11c09a, 0x11c0a4, 0x11c2fb, 0x11c37a, 0x11c38b, 0x11c404, 0x11c417,
        0x11c46a, 0x11c505, 0x11c5a6, 0x11c6da, 0x11c707, 0x11c724, 0x11c90a, 0x11c92b, 0x11ca8a, 0x11ca9b, 0x11cb7a,
        0x11d004, 0x11d07a, 0x11d084, 0x11d0aa, 0x11d0b4, 0x11d31b, 0x11d37a, 0x11d3ab, 0x11d3ba, 0x11d3cb, 0x11d3ea,
        0x11d3fb, 0x11d464, 0x11d47b, 0x11d48a, 0x11d505, 0x11d5aa, 0x11d604, 0x11d66a, 0x11d674, 0x11d69a, 0x11d6a4,
        0x11d8ab, 0x11d8fa, 0x11d90b, 0x11d92a, 0x11d93b, 0x11d984, 0x11d99a, 0x11da05, 0x11daaa, 0x11ee04, 0x11ef3b,
        0x11ef77, 0x11ef9a, 0x11f00b, 0x11f024, 0x11f03b, 0x11f044, 0x11f11a, 0x11f124, 0x11f34b, 0x11f3ba, 0x11f3eb,
        0x11f437, 0x11f505, 0x11f5ab, 0x11f5ba, 0x11fb04, 0x11fb1a, 0x11fc06, 0x11fd58, 0x11ff2a, 0x11fff7, 0x120004,
        0x1239aa, 0x124006, 0x1246fa, 0x124707, 0x12475a, 0x124804, 0x12544a, 0x12f904, 0x12ff17, 0x12ff3a, 0x130004,
        0x13430a, 0x13440b, 0x134414, 0x13447b, 0x13456a, 0x134604, 0x143fba, 0x144004, 0x14647a, 0x161004, 0x1611eb,
        0x161305, 0x1613aa, 0x168004, 0x16a39a, 0x16a404, 0x16a5fa, 0x16a605, 0x16a6aa, 0x16a6e7, 0x16a704, 0x16abfa,
        0x16ac05, 0x16acaa, 0x16ad04, 0x16aeea, 0x16af0b, 0x16af57, 0x16af6a, 0x16b004, 0x16b30b, 0x16b377, 0x16b3c8,
        0x16b403, 0x16b447, 0x16b458, 0x16b46a, 0x16b505, 0x16b5aa, 0x16b5b6, 0x16b62a, 0x16b634, 0x16b78a, 0x16b7d4,
        0x16b90a, 0x16d403, 0x16d434, 0x16d6b3, 0x16d6d7, 0x16d705, 0x16d7aa, 0x16e400, 0x16e601, 0x16e806, 0x16e977,
        0x16e9ba, 0x16f004, 0x16f4ba, 0x16f4fb, 0x16f504, 0x16f51b, 0x16f88a, 0x16f8fb, 0x16f933, 0x16fa0a, 0x16fe03,
        0x16fe27, 0x16fe33, 0x16fe4b, 0x16fe5a, 0x16ff0b, 0x16ff2a, 0x170004, 0x187f8a, 0x188004, 0x18cd6a, 0x18cff4,
        0x18d09a, 0x1aff03, 0x1aff4a, 0x1aff53, 0x1affca, 0x1affd3, 0x1afffa, 0x1b0004, 0x1b123a, 0x1b1324, 0x1b133a,
        0x1b1504, 0x1b153a, 0x1b1554, 0x1b156a, 0x1b1644, 0x1b168a, 0x1b1704, 0x1b2fca, 0x1bc004, 0x1bc6ba, 0x1bc704,
        0x1bc7da, 0x1bc804, 0x1bc89a, 0x1bc904, 0x1bc9aa, 0x1bc9c8, 0x1bc9db, 0x1bc9f7, 0x1bca0a, 0x1cc008, 0x1ccf05,
        0x1ccfaa, 0x1cd008, 0x1ceb4a, 0x1cf00b, 0x1cf2ea, 0x1cf30b, 0x1cf47a, 0x1cf508, 0x1cfc4a, 0x1d0008, 0x1d0f6a,
        0x1d1008, 0x1d127a, 0x1d1298, 0x1d165b, 0x1d16a8, 0x1d16db, 0x1d173a, 0x1d17bb, 0x1d1838, 0x1d185b, 0x1d18c8,
        0x1d1aab, 0x1d1ae8, 0x1d1eba, 0x1d2008, 0x1d242b, 0x1d2458, 0x1d246a, 0x1d2c06, 0x1d2d4a, 0x1d2e06, 0x1d2f4a,
        0x1d3008, 0x1d357a, 0x1d3606, 0x1d379a, 0x1d4000, 0x1d41a1, 0x1d4340, 0x1d44e1, 0x1d455a, 0x1d4561, 0x1d4680,
        0x1d4821, 0x1d49c0, 0x1d49da, 0x1d49e0, 0x1d4a0a, 0x1d4a20, 0x1d4a3a, 0x1d4a50, 0x1d4a7a, 0x1d4a90, 0x1d4ada,
        0x1d4ae0, 0x1d4b61, 0x1d4baa, 0x1d4bb1, 0x1d4bca, 0x1d4bd1, 0x1d4c4a, 0x1d4c51, 0x1d4d00, 0x1d4ea1, 0x1d5040,
        0x1d506a, 0x1d5070, 0x1d50ba, 0x1d50d0, 0x1d515a, 0x1d5160, 0x1d51da, 0x1d51e1, 0x1d5380, 0x1d53aa, 0x1d53b0,
        0x1d53fa, 0x1d5400, 0x1d545a, 0x1d5460, 0x1d547a, 0x1d54a0, 0x1d551a, 0x1d5521, 0x1d56c0, 0x1d5861, 0x1d5a00,
        0x1d5ba1, 0x1d5d40, 0x1d5ee1, 0x1d6080, 0x1d6221, 0x1d63c0, 0x1d6561, 0x1d6700, 0x1d68a1, 0x1d6a6a, 0x1d6a80,
        0x1d6c18, 0x1d6c21, 0x1d6db8, 0x1d6dc1, 0x1d6e20, 0x1d6fb8, 0x1d6fc1, 0x1d7158, 0x1d7161, 0x1d71c0, 0x1d7358,
        0x1d7361, 0x1d74f8, 0x1d7501, 0x1d7560, 0x1d76f8, 0x1d7701, 0x1d7898, 0x1d78a1, 0x1d7900, 0x1d7a98, 0x1d7aa1,
        0x1d7c38, 0x1d7c41, 0x1d7ca0, 0x1d7cb1, 0x1d7cca, 0x1d7ce5, 0x1d8008, 0x1da00b, 0x1da378, 0x1da3bb, 0x1da6d8,
        0x1da75b, 0x1da768, 0x1da84b, 0x1da858, 0x1da877, 0x1da8ca, 0x1da9bb, 0x1daa0a, 0x1daa1b, 0x1dab0a, 0x1df001,
        0x1df0a4, 0x1df0b1, 0x1df1fa, 0x1df251, 0x1df2ba, 0x1e000b, 0x1e007a, 0x1e008b, 0x1e019a, 0x1e01bb, 0x1e022a,
        0x1e023b, 0x1e025a, 0x1e026b, 0x1e02ba, 0x1e0303, 0x1e06ea, 0x1e08fb, 0x1e090a, 0x1e1004, 0x1e12da, 0x1e130b,
        0x1e1373, 0x1e13ea, 0x1e1405, 0x1e14aa, 0x1e14e4, 0x1e14f8, 0x1e150a, 0x1e2904, 0x1e2aeb, 0x1e2afa, 0x1e2c04,
        0x1e2ecb, 0x1e2f05, 0x1e2faa, 0x1e2ff8, 0x1e300a, 0x1e4d04, 0x1e4eb3, 0x1e4ecb, 0x1e4f05, 0x1e4faa, 0x1e5d04,
        0x1e5eeb, 0x1e5f04, 0x1e5f15, 0x1e5fba, 0x1e5ff7, 0x1e600a, 0x1e7e04, 0x1e7e7a, 0x1e7e84, 0x1e7eca, 0x1e7ed4,
        0x1e7efa, 0x1e7f04, 0x1e7ffa, 0x1e8004, 0x1e8c5a, 0x1e8c76, 0x1e8d0b, 0x1e8d7a, 0x1e9000, 0x1e9221, 0x1e944b,
        0x1e94b3, 0x1e94ca, 0x1e9505, 0x1e95aa, 0x1e95e7, 0x1e960a, 0x1ec716, 0x1ecac8, 0x1ecad6, 0x1ecb08, 0x1ecb16,
        0x1ecb5a, 0x1ed016, 0x1ed2e8, 0x1ed2f6, 0x1ed3ea, 0x1ee004, 0x1ee04a, 0x1ee054, 0x1ee20a, 0x1ee214, 0x1ee23a,
        0x1ee244, 0x1ee25a, 0x1ee274, 0x1ee28a, 0x1ee294, 0x1ee33a, 0x1ee344, 0x1ee38a, 0x1ee394, 0x1ee3aa, 0x1ee3b4,
        0x1ee3ca, 0x1ee424, 0x1ee43a, 0x1ee474, 0x1ee48a, 0x1ee494, 0x1ee4aa, 0x1ee4b4, 0x1ee4ca, 0x1ee4d4, 0x1ee50a,
        0x1ee514, 0x1ee53a, 0x1ee544, 0x1ee55a, 0x1ee574, 0x1ee58a, 0x1ee594, 0x1ee5aa, 0x1ee5b4, 0x1ee5ca, 0x1ee5d4,
        0x1ee5ea, 0x1ee5f4, 0x1ee60a, 0x1ee614, 0x1ee63a, 0x1ee644, 0x1ee65a, 0x1ee674, 0x1ee6ba, 0x1ee6c4, 0x1ee73a,
        0x1ee744, 0x1ee78a, 0x1ee794, 0x1ee7da, 0x1ee7e4, 0x1ee7fa, 0x1ee804, 0x1ee8aa, 0x1ee8b4, 0x1ee9ca, 0x1eea14,
        0x1eea4a, 0x1eea54, 0x1eeaaa, 0x1eeab4, 0x1eebca, 0x1eef08, 0x1eef2a, 0x1f0008, 0x1f02ca, 0x1f0308, 0x1f094a,
        0x1f0a08, 0x1f0afa, 0x1f0b18, 0x1f0c0a, 0x1f0c18, 0x1f0d0a, 0x1f0d18, 0x1f0f6a, 0x1f1006, 0x1f10d8, 0x1f1aea,
        0x1f1e68, 0x1f203a, 0x1f2108, 0x1f23ca, 0x1f2408, 0x1f249a, 0x1f2508, 0x1f252a, 0x1f2608, 0x1f266a, 0x1f3008,
        0x1f6d8a, 0x1f6dc8, 0x1f6eda, 0x1f6f08, 0x1f6fda, 0x1f7008, 0x1f777a, 0x1f77b8, 0x1f7daa, 0x1f7e08, 0x1f7eca,
        0x1f7f08, 0x1f7f1a, 0x1f8008, 0x1f80ca, 0x1f8108, 0x1f848a, 0x1f8508, 0x1f85aa, 0x1f8608, 0x1f888a, 0x1f8908,
        0x1f8aea, 0x1f8b08, 0x1f8bca, 0x1f8c08, 0x1f8c2a, 0x1f9008, 0x1fa54a, 0x1fa608, 0x1fa6ea, 0x1fa708, 0x1fa7da,
        0x1fa808, 0x1fa8aa, 0x1fa8f8, 0x1fac7a, 0x1face8, 0x1fadda, 0x1fadf8, 0x1faeaa, 0x1faf08, 0x1faf9a, 0x1fb008,
        0x1fb93a, 0x1fb948, 0x1fbf05, 0x1fbfaa, 0x200004, 0x2a6e0a, 0x2a7004, 0x2b73aa, 0x2b7404, 0x2b81ea, 0x2b8204,
        0x2cea2a, 0x2ceb04, 0x2ebe1a, 0x2ebf04, 0x2ee5ea, 0x2f8004, 0x2fa1ea, 0x300004, 0x3134ba, 0x313504, 0x323b0a,
        0xe0100b, 0xe01f0a,
    ];
    let end = RUNS.partition_point(|&run| (run >> 4) <= c as u32);
    RUNS[end - 1] & 15
}

/// Expand PCRE `\Q...\E` literal quoting (and stray `\E`) before handing a `-P` pattern
/// to Rust `regex` or `BackrefRegex`.
pub(crate) fn pcre_preprocess(pat: &str) -> String {
    if !pat.contains("\\Q") && !pat.contains("\\E") && !pat.contains("(?#") {
        return pat.to_string();
    }
    let cs: Vec<char> = pat.chars().collect();
    let mut out = String::with_capacity(pat.len());
    let mut i = 0usize;
    let mut in_br = false;
    while i < cs.len() {
        let c = cs[i];
        if c == '\\' && i + 1 < cs.len() {
            match cs[i + 1] {
                'Q' => {
                    i += 2;
                    while i < cs.len() {
                        if cs[i] == '\\' && i + 1 < cs.len() && cs[i + 1] == 'E' {
                            i += 2;
                            break;
                        }
                        let ch = cs[i];
                        let need_esc = if in_br {
                            matches!(ch, '\\' | ']' | '-' | '^' | '[')
                        } else {
                            matches!(ch, '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$')
                        };
                        if need_esc {
                            out.push('\\');
                        }
                        out.push(ch);
                        i += 1;
                    }
                    continue;
                }
                'E' => {
                    i += 2;
                    continue;
                }
                next => {
                    out.push('\\');
                    out.push(next);
                    i += 2;
                    continue;
                }
            }
        }
        if !in_br && cs[i..].starts_with(&['(', '?', '#']) {
            if let Some(end) = cs[i..].iter().position(|&c| c == ')') {
                i += end + 1;
                continue;
            }
        }
        if !in_br && c == '[' {
            in_br = true;
            out.push('[');
            i += 1;
            if i < cs.len() && cs[i] == '^' {
                out.push('^');
                i += 1;
            }
            if i < cs.len() && cs[i] == ']' {
                out.push(']');
                i += 1;
            }
            continue;
        }
        if in_br && c == ']' {
            in_br = false;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Validate all match resets before grep rewrites a simple prefix into a DFA.
pub(crate) fn pcre_reset_k(pat: &str) -> Result<bool, &'static str> {
    if !pat.contains("\\K") {
        return Ok(false);
    }
    let mut found = false;
    let cs: Vec<char> = pat.chars().collect();
    let mut i = 0usize;
    let mut in_br = false;
    while i < cs.len() {
        let c = cs[i];
        if !in_br {
            if c == '\\' && i + 1 < cs.len() {
                if cs[i + 1] == 'K' {
                    found = true;
                    let mut j = i + 2;
                    let repeated = match cs.get(j) {
                        Some('?' | '*' | '+') => true,
                        Some('{') if cs.get(j + 1).is_some_and(char::is_ascii_digit) => {
                            j += 1;
                            while cs.get(j).is_some_and(char::is_ascii_digit) { j += 1; }
                            if cs.get(j) == Some(&',') {
                                j += 1;
                                while cs.get(j).is_some_and(char::is_ascii_digit) { j += 1; }
                            }
                            cs.get(j) == Some(&'}')
                        }
                        _ => false,
                    };
                    if repeated {
                        return Err("quantifier does not follow a repeatable item");
                    }
                }
                i += 2;
                continue;
            }
            if c == '[' {
                in_br = true;
                i += 1;
                if i < cs.len() && cs[i] == '^' { i += 1; }
                if i < cs.len() && cs[i] == ']' { i += 1; }
                continue;
            }
        } else if c == '\\' && i + 1 < cs.len() {
            i += 2;
            continue;
        } else if c == ']' {
            in_br = false;
        }
        i += 1;
    }
    Ok(found)
}

#[derive(Clone)]
enum BrCondition {
    Groups(Vec<usize>),
    Recursion,
    Assertion(bool, Box<BrNode>),
}

#[derive(Clone)]
enum BrNode {
    Case(bool, Box<BrNode>),
    Seq(Vec<BrNode>),
    Alt(Vec<BrNode>),
    Lit(char),
    RawByte(u8),
    Any(bool),
    Class { neg: bool, ranges: Vec<(char, char)>, classes: Vec<PosixCls>, raw_bytes: Vec<u8> },
    AnchorStart(bool),
    AnchorEnd(bool),
    SearchStart,
    BufferStart,
    BufferEnd,
    FinalEnd,
    WordStart,
    WordEnd,
    WordBound(bool), // true = \b, false = \B
    ResetStart,      // PCRE \K
    Group(usize, Box<BrNode>),
    Atomic(Box<BrNode>),
    Lookahead(bool, Box<BrNode>),
    Lookbehind(bool, Box<BrNode>),
    Backref(usize),
    NamedRef(Vec<usize>),
    Conditional(BrCondition, Box<BrNode>, Box<BrNode>),
    NamedCall(String),
    Call(usize),
    Newline,
    Rep { node: Box<BrNode>, min: usize, max: Option<usize>, lazy: bool },
}

#[derive(Clone)]
struct BrClass {
    icase: bool,
    neg: bool,
    ranges: Vec<(char, char)>,
    classes: Vec<PosixCls>,
    /// Precomputed 128-bit ASCII match mask (already accounts for `neg` and `icase`).
    ascii_lo: u64,
    ascii_hi: u64,
    /// Precomputed 128-bit raw non-ASCII byte (`0x80..=0xFF`) membership bitmap (before `neg`).
    raw_lo: u64,
    raw_hi: u64,
}

impl BrClass {
    fn new(neg: bool, ranges: Vec<(char, char)>, classes: Vec<PosixCls>, raw_bytes: Vec<u8>, icase: bool) -> Self {
        let mut ascii_lo = 0u64;
        let mut ascii_hi = 0u64;
        for b in 0u8..128 {
            let ch = b as char;
            let mut hit = ranges.iter().any(|&(lo, hi)| {
                if icase {
                    let cl = ch.to_ascii_lowercase();
                    let lol = lo.to_ascii_lowercase();
                    let hil = hi.to_ascii_lowercase();
                    (cl >= lol && cl <= hil) || (ch >= lo && ch <= hi)
                } else {
                    ch >= lo && ch <= hi
                }
            });
            if !hit {
                hit = classes.iter().any(|c| c.matches(ch));
            }
            if hit != neg {
                if b < 64 {
                    ascii_lo |= 1u64 << b;
                } else {
                    ascii_hi |= 1u64 << (b - 64);
                }
            }
        }
        let mut raw_lo = 0u64;
        let mut raw_hi = 0u64;
        for b in raw_bytes {
            if b >= 128 {
                if b < 192 {
                    raw_lo |= 1u64 << (b - 128);
                } else {
                    raw_hi |= 1u64 << (b - 192);
                }
            }
        }
        Self { icase, neg, ranges, classes, ascii_lo, ascii_hi, raw_lo, raw_hi }
    }

    #[inline]
    fn matches_ascii(&self, b: u8) -> bool {
        if b < 64 {
            ((self.ascii_lo >> b) & 1) != 0
        } else {
            ((self.ascii_hi >> (b - 64)) & 1) != 0
        }
    }

    #[inline]
    fn has_raw(&self) -> bool {
        (self.raw_lo | self.raw_hi) != 0
    }

    #[inline]
    fn matches_raw_byte(&self, b: u8) -> bool {
        if b < 192 {
            ((self.raw_lo >> (b - 128)) & 1) != 0
        } else {
            ((self.raw_hi >> (b - 192)) & 1) != 0
        }
    }
}

#[derive(Clone)]
enum BrInst {
    Lit(char, bool),
    RawByte(u8),
    Any(bool),
    Class(usize),
    AnchorStart(bool),
    AnchorEnd(bool),
    SearchStart,
    BufferStart,
    BufferEnd,
    FinalEnd,
    WordStart,
    WordEnd,
    WordBound(bool),
    ResetStart,
    GroupStart(usize),
    GroupEnd(usize),
    Lookahead { want: bool, body: usize, after: usize, otherwise: Option<usize> },
    Lookbehind { want: bool, body: usize, after: usize, fixed_len: Option<usize> },
    Backref(usize, bool),
    NamedRef(Vec<usize>, bool),
    Conditional(Vec<usize>, usize),
    Recursing(usize),
    Call(usize),
    Newline,
    Jump(usize),
    Split(usize, usize),
    AtomicStart(usize),
    AtomicEnd(usize),
    RepInit(usize),
    RepStep {
        slot: usize,
        min: usize,
        max: Option<usize>,
        lazy: bool,
        body: usize,
        exit: usize,
    },
    Match,
}

#[derive(Clone)]
pub(crate) struct BackrefRegex {
    prog: Vec<BrInst>,
    classes: Vec<BrClass>,
    num_groups: usize,
    entries: Vec<usize>,
    num_reps: usize,
    icase: bool,
    multiline: bool,
    pcre: bool,
    c_locale: bool,
    raw_boundary: bool,
    anchored_start: bool,
    /// Optional exact literal anchored to the match start (at byte offset `-prefix_offset`,
    /// where `0` is a direct leading literal and `> 0` is a leading fixed-width positive lookbehind).
    prefix_lit: Option<(memchr::memmem::Finder<'static>, usize)>,
    /// Required exact literals that must appear in the haystack (sorted longest-first).
    /// `bool` is `true` if guaranteed at `>= start`, `false` if inside a positive lookbehind.
    req_finders: Vec<(memchr::memmem::Finder<'static>, bool)>,
}

fn br_fixed_byte_len(node: &BrNode, icase: bool) -> Option<usize> {
    match node {
        BrNode::Lit(c) => {
            if !icase || c.is_ascii() {
                Some(c.len_utf8())
            } else {
                None
            }
        }
        BrNode::RawByte(_) => Some(1),
        BrNode::Seq(items) => items.iter().try_fold(0usize, |acc, it| {
            acc.checked_add(br_fixed_byte_len(it, icase)?)
        }),
        BrNode::Alt(branches) => {
            let first = br_fixed_byte_len(branches.first()?, icase)?;
            for b in &branches[1..] {
                if br_fixed_byte_len(b, icase)? != first {
                    return None;
                }
            }
            Some(first)
        }
        BrNode::Group(_, inner) => br_fixed_byte_len(inner, icase),
        BrNode::Rep { node, min, max: Some(m), .. } if *min == *m => {
            br_fixed_byte_len(node, icase)?.checked_mul(*min)
        }
        BrNode::Class { neg: false, ranges, classes, raw_bytes }
            if (!ranges.is_empty() || !classes.is_empty() || !raw_bytes.is_empty())
                && ranges.iter().all(|&(_, hi)| hi <= '\x7f')
                && classes.iter().all(|c| {
                    matches!(c, PosixCls::Blank | PosixCls::Digit | PosixCls::Xdigit)
                }) =>
        {
            Some(1)
        }
        BrNode::AnchorStart(_)
        | BrNode::AnchorEnd(_)
        | BrNode::SearchStart
        | BrNode::BufferStart
        | BrNode::BufferEnd
        | BrNode::FinalEnd
        | BrNode::WordStart
        | BrNode::WordEnd
        | BrNode::WordBound(_)
        | BrNode::ResetStart
        | BrNode::Lookahead(..)
        | BrNode::Lookbehind(..) => Some(0),
        _ => None,
    }
}

fn br_collect_prefix_bytes(node: &BrNode, out: &mut Vec<u8>) -> bool {
    match node {
        BrNode::Lit(c) => {
            let mut tmp = [0u8; 4];
            let s = c.encode_utf8(&mut tmp);
            if s == "\n" || s == "\r" {
                return false;
            }
            out.extend_from_slice(s.as_bytes());
            true
        }
        BrNode::RawByte(b) => {
            out.push(*b);
            true
        }
        BrNode::AnchorStart(_) => out.is_empty(),
        BrNode::Group(_, inner) => br_collect_prefix_bytes(inner, out),
        BrNode::Seq(items) => {
            for it in items {
                if !br_collect_prefix_bytes(it, out) {
                    return false;
                }
            }
            true
        }
        _ => false,
    }
}

fn br_extract_prefix(root: &BrNode, icase: bool) -> Option<(memchr::memmem::Finder<'static>, usize)> {
    if icase {
        return None;
    }
    let mut direct = Vec::new();
    let _ = br_collect_prefix_bytes(root, &mut direct);
    if !direct.is_empty() {
        return Some((memchr::memmem::Finder::new(&direct).into_owned(), 0));
    }
    // Check leading positive fixed-length lookbehind, e.g. `(?<=bar)[0-9]+`.
    let first_non_anchor = match root {
        BrNode::Seq(items) => items.iter().find(|n| !matches!(n, BrNode::AnchorStart(_))),
        other => Some(other),
    };
    if let Some(BrNode::Lookbehind(true, inner)) = first_non_anchor {
        if let Some(flen) = br_fixed_byte_len(inner, false) {
            if flen > 0 {
                let mut lb_pre = Vec::new();
                let _ = br_collect_prefix_bytes(inner, &mut lb_pre);
                if !lb_pre.is_empty() {
                    return Some((memchr::memmem::Finder::new(&lb_pre).into_owned(), flen));
                }
            }
        }
    }
    None
}

fn br_collect_req_lits(node: &BrNode, in_lb: bool, cur: &mut Vec<u8>, out: &mut Vec<(Vec<u8>, bool)>) {
    let flush = |cur: &mut Vec<u8>, in_lb: bool, out: &mut Vec<(Vec<u8>, bool)>| {
        if !cur.is_empty() {
            out.push((std::mem::take(cur), !in_lb));
        }
    };
    match node {
        BrNode::Lit(c) => {
            let mut tmp = [0u8; 4];
            let s = c.encode_utf8(&mut tmp);
            if s == "\n" || s == "\r" {
                flush(cur, in_lb, out);
            } else {
                cur.extend_from_slice(s.as_bytes());
            }
        }
        BrNode::RawByte(b) => {
            cur.push(*b);
        }
        BrNode::Group(_, inner) => br_collect_req_lits(inner, in_lb, cur, out),
        BrNode::Seq(items) => {
            for it in items {
                br_collect_req_lits(it, in_lb, cur, out);
            }
        }
        BrNode::Lookahead(true, inner) => {
            flush(cur, in_lb, out);
            let mut sub = Vec::new();
            br_collect_req_lits(inner, in_lb, &mut sub, out);
            flush(&mut sub, in_lb, out);
        }
        BrNode::Lookbehind(true, inner) => {
            flush(cur, in_lb, out);
            let mut sub = Vec::new();
            br_collect_req_lits(inner, true, &mut sub, out);
            flush(&mut sub, true, out);
        }
        BrNode::Rep { node, min, .. } if *min >= 1 => {
            flush(cur, in_lb, out);
            let mut sub = Vec::new();
            br_collect_req_lits(node, in_lb, &mut sub, out);
            flush(&mut sub, in_lb, out);
        }
        _ => flush(cur, in_lb, out),
    }
}

fn br_extract_req_finders(root: &BrNode, icase: bool, pcre: bool) -> Vec<(memchr::memmem::Finder<'static>, bool)> {
    if icase {
        return Vec::new();
    }
    let mut cur = Vec::new();
    let mut raw = Vec::new();
    br_collect_req_lits(root, false, &mut cur, &mut raw);
    if !cur.is_empty() {
        raw.push((cur, true));
    }
    if !pcre {
        raw.retain(|(b, _)| b.len() >= 2);
    }
    raw.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
    let mut dedup: Vec<(Vec<u8>, bool)> = Vec::new();
    for (bytes, from_start) in raw {
        if let Some(existing) = dedup.iter_mut().find(|(b, _)| *b == bytes) {
            existing.1 &= from_start;
        } else {
            dedup.push((bytes, from_start));
        }
    }
    dedup
        .into_iter()
        .take(4)
        .map(|(b, fs)| (memchr::memmem::Finder::new(&b).into_owned(), fs))
        .collect()
}

struct BrCompiler {
    names: std::collections::HashMap<String, Vec<usize>>,
    prog: Vec<BrInst>,
    classes: Vec<BrClass>,
    num_reps: usize,
    icase: bool,
}

impl BrCompiler {
    fn compile(node: BrNode, num_groups: usize, icase: bool, pcre: bool, names: std::collections::HashMap<String, Vec<usize>>) -> BackrefRegex {
        let prefix_lit = br_extract_prefix(&node, icase);
        let req_finders = br_extract_req_finders(&node, icase, pcre);
        let mut c = Self { names, prog: Vec::new(), classes: Vec::new(), num_reps: 0, icase };
        c.emit(node);
        c.prog.push(BrInst::Match);
        let anchored_start = matches!(c.prog.first(), Some(BrInst::AnchorStart(_)));
        let multiline = matches!(c.prog.first(), Some(BrInst::AnchorStart(true)));
        let mut entries = Vec::new();
        if c.prog.iter().any(|op| matches!(op, BrInst::Call(_))) {
            entries.resize(num_groups + 1, 0);
            // A branch reset may reuse group numbers. Calls target the first definition.
            for (pc, op) in c.prog.iter().enumerate().rev() {
                if let BrInst::GroupStart(id) = op { entries[*id] = pc; }
            }
        }
        BackrefRegex {
            prog: c.prog,
            entries,
            classes: c.classes,
            num_groups,
            num_reps: c.num_reps,
            icase,
            multiline,
            pcre,
            c_locale: false,
            raw_boundary: false,
            anchored_start,
            prefix_lit,
            req_finders,
        }
    }

    fn emit(&mut self, node: BrNode) {
        match node {
            BrNode::Case(icase, inner) => {
                let saved = std::mem::replace(&mut self.icase, icase);
                self.emit(*inner);
                self.icase = saved;
            }
            BrNode::Lit(ch) => self.prog.push(BrInst::Lit(ch, self.icase)),
            BrNode::RawByte(b) => self.prog.push(BrInst::RawByte(b)),
            BrNode::Any(dotall) => self.prog.push(BrInst::Any(dotall)),
            BrNode::Class { neg, ranges, classes, raw_bytes } => {
                let id = self.classes.len();
                self.classes.push(BrClass::new(neg, ranges, classes, raw_bytes, self.icase));
                self.prog.push(BrInst::Class(id));
            }
            BrNode::AnchorStart(multiline) => self.prog.push(BrInst::AnchorStart(multiline)),
            BrNode::AnchorEnd(multiline) => self.prog.push(BrInst::AnchorEnd(multiline)),
            BrNode::SearchStart => self.prog.push(BrInst::SearchStart),
            BrNode::BufferStart => self.prog.push(BrInst::BufferStart),
            BrNode::BufferEnd => self.prog.push(BrInst::BufferEnd),
            BrNode::FinalEnd => self.prog.push(BrInst::FinalEnd),
            BrNode::WordStart => self.prog.push(BrInst::WordStart),
            BrNode::WordEnd => self.prog.push(BrInst::WordEnd),
            BrNode::WordBound(w) => self.prog.push(BrInst::WordBound(w)),
            BrNode::ResetStart => self.prog.push(BrInst::ResetStart),
            BrNode::Backref(idx) => self.prog.push(BrInst::Backref(idx, self.icase)),
            BrNode::NamedRef(ids) => self.prog.push(BrInst::NamedRef(ids, self.icase)),
            BrNode::Newline => self.prog.push(BrInst::Newline),
            BrNode::Call(idx) => self.prog.push(BrInst::Call(idx)),
            BrNode::NamedCall(name) => {
                // Resolve after parsing, so calls may precede the definition.
                let id = self.names.get(&name).map_or(usize::MAX, |ids| ids[0]);
                self.prog.push(BrInst::Call(id));
            }
            BrNode::Conditional(condition, yes, no) => {
                let test = self.prog.len();
                match condition {
                    BrCondition::Groups(ids) => self.prog.push(BrInst::Conditional(ids, 0)),
                    BrCondition::Recursion => self.prog.push(BrInst::Recursing(0)),
                    BrCondition::Assertion(want, inner) => self.emit(BrNode::Lookahead(want, inner)),
                }
                self.emit(*yes);
                let jump = self.prog.len();
                self.prog.push(BrInst::Jump(0));
                let otherwise = self.prog.len();
                match &mut self.prog[test] {
                    BrInst::Conditional(_, no) | BrInst::Recursing(no) => *no = otherwise,
                    BrInst::Lookahead { otherwise: no, .. } => *no = Some(otherwise),
                    _ => unreachable!(),
                }
                self.emit(*no);
                self.prog[jump] = BrInst::Jump(self.prog.len());
            }
            BrNode::Group(idx, inner) => {
                self.prog.push(BrInst::GroupStart(idx));
                self.emit(*inner);
                self.prog.push(BrInst::GroupEnd(idx));
            }
            BrNode::Lookahead(want, inner) => {
                let la_pc = self.prog.len();
                self.prog.push(BrInst::Lookahead { want, body: 0, after: 0, otherwise: None });
                let body_pc = self.prog.len();
                self.emit(*inner);
                self.prog.push(BrInst::Match);
                let after_pc = self.prog.len();
                self.prog[la_pc] = BrInst::Lookahead { want, body: body_pc, after: after_pc, otherwise: None };
            }
            BrNode::Lookbehind(want, inner) => {
                let fixed_len = br_fixed_byte_len(&inner, self.icase);
                let lb_pc = self.prog.len();
                self.prog.push(BrInst::Lookbehind { want, body: 0, after: 0, fixed_len });
                let body_pc = self.prog.len();
                self.emit(*inner);
                self.prog.push(BrInst::Match);
                let after_pc = self.prog.len();
                self.prog[lb_pc] = BrInst::Lookbehind { want, body: body_pc, after: after_pc, fixed_len };
            }
            BrNode::Seq(items) => {
                for it in items {
                    self.emit(it);
                }
            }
            BrNode::Alt(branches) => {
                let len = branches.len();
                if len == 0 {
                    return;
                }
                let mut jumps = Vec::with_capacity(len.saturating_sub(1));
                for (i, br) in branches.into_iter().enumerate() {
                    if i + 1 < len {
                        let split_pc = self.prog.len();
                        self.prog.push(BrInst::Split(0, 0));
                        let br_start = self.prog.len();
                        self.emit(br);
                        let jmp_pc = self.prog.len();
                        self.prog.push(BrInst::Jump(0));
                        jumps.push(jmp_pc);
                        let next_pc = self.prog.len();
                        self.prog[split_pc] = BrInst::Split(br_start, next_pc);
                    } else {
                        self.emit(br);
                    }
                }
                let end_pc = self.prog.len();
                for j in jumps {
                    self.prog[j] = BrInst::Jump(end_pc);
                }
            }
            BrNode::Atomic(inner) => {
                let slot = self.num_reps;
                self.num_reps += 1;
                self.prog.push(BrInst::AtomicStart(slot));
                self.emit(*inner);
                self.prog.push(BrInst::AtomicEnd(slot));
            }
            BrNode::Rep { node, min, max, lazy } => {
                let slot = self.num_reps;
                self.num_reps += 1;
                self.prog.push(BrInst::RepInit(slot));
                let step_pc = self.prog.len();
                self.prog.push(BrInst::RepStep { slot, min, max, lazy, body: 0, exit: 0 });
                let body_pc = self.prog.len();
                self.emit(*node);
                self.prog.push(BrInst::Jump(step_pc));
                let exit_pc = self.prog.len();
                self.prog[step_pc] = BrInst::RepStep { slot, min, max, lazy, body: body_pc, exit: exit_pc };
            }
        }
    }
}

struct BrParser {
    cs: Vec<char>,
    pos: usize,
    groups: usize,
    depth: usize,
    pcre: bool,
    default_icase: bool,
    multiline: bool,
    dotall: bool,
    c_locale: bool,
    icase: bool,
    extended: bool,
    ungreedy: bool,
    dup_names: bool,
    names: std::collections::HashMap<String, Vec<usize>>,
}

impl BrParser {
    fn parse(ere: &str, mut icase: bool, line_sep: Option<u8>, pcre: bool, c_locale: bool) -> Result<BackrefRegex, String> {
        let mut src = ere;
        let mut multiline = line_sep == Some(b'\n');
        let mut dotall = !pcre && line_sep.is_none();
        if pcre {
            while let Some((flags, rest)) = src.strip_prefix("(?").and_then(|s| s.split_once(')')) {
                if flags.is_empty() || !flags.chars().all(|c| matches!(c, 'i' | 's' | 'm')) { break; }
                icase |= flags.contains('i');
                dotall |= flags.contains('s');
                multiline |= flags.contains('m');
                src = rest;
            }
        }
        let mut p = Self {
            cs: src.chars().collect(), pos: 0, groups: 0, depth: 0, pcre,
            multiline, dotall, c_locale,
            default_icase: icase, icase, extended: false, ungreedy: false, dup_names: false, names: Default::default(),
        };
        let root = p.parse_alt()?;
        if p.pos < p.cs.len() {
            return Err("unmatched ')'".into());
        }
        let mut re = BrCompiler::compile(root, p.groups, icase, pcre, p.names);
        if re.prog.iter().any(|op| match op {
            BrInst::Call(i) => *i > p.groups,
            BrInst::Conditional(ids, _) => ids.iter().any(|&i| i > p.groups),
            _ => false,
        }) {
            return Err("reference to non-existent subpattern".into());
        }
        re.c_locale = c_locale;
        Ok(re)
    }

    fn group_name(&mut self, end: char) -> Result<String, String> {
        let start = self.pos;
        while self.cs.get(self.pos).is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_') {
            self.pos += 1;
        }
        if self.pos == start || self.cs[start].is_ascii_digit() || self.cs.get(self.pos) != Some(&end) {
            return Err("invalid capture name".into());
        }
        let name = self.cs[start..self.pos].iter().collect();
        self.pos += 1;
        Ok(name)
    }

    fn named_ref(&mut self, end: char) -> Result<BrNode, String> {
        let name = self.group_name(end)?;
        let ids = self.names.get(&name).ok_or_else(|| format!("unknown capture name '{}'", name))?;
        Ok(if ids.len() == 1 { BrNode::Backref(ids[0]) } else { BrNode::NamedRef(ids.clone()) })
    }

    // Run between tokens, never in bracket expressions or escaped literals.
    fn skip_layout(&mut self) -> Result<(), String> {
        if !self.pcre { return Ok(()); }
        while let Some(&c) = self.cs.get(self.pos) {
            if self.extended && c.is_ascii_whitespace() {
                self.pos += 1;
            } else if self.extended && c == '#' {
                while self.pos < self.cs.len() && self.cs[self.pos] != '\n' { self.pos += 1; }
            } else if self.cs[self.pos..].starts_with(&['(', '?', '#']) {
                let end = self.cs[self.pos..].iter().position(|&c| c == ')')
                    .ok_or("unterminated PCRE comment")?;
                self.pos += end + 1;
            } else {
                break;
            }
        }
        Ok(())
    }

    fn octal_escape(&mut self, first: char) -> char {
        let mut n = first.to_digit(8).unwrap();
        for _ in 0..2 {
            let Some(d) = self.cs.get(self.pos).and_then(|c| c.to_digit(8)) else { break };
            n = n * 8 + d;
            self.pos += 1;
        }
        char::from_u32(n).unwrap()
    }

    fn space_ranges(kind: char) -> Vec<(char, char)> {
        if matches!(kind, 'h' | 'H') {
            vec![('\t', '\t'), (' ', ' '), ('\u{a0}', '\u{a0}'), ('\u{1680}', '\u{1680}'),
                ('\u{180e}', '\u{180e}'), ('\u{2000}', '\u{200a}'), ('\u{202f}', '\u{202f}'),
                ('\u{205f}', '\u{205f}'), ('\u{3000}', '\u{3000}')]
        } else {
            vec![('\n', '\r'), ('\u{85}', '\u{85}'), ('\u{2028}', '\u{2029}')]
        }
    }

    fn parse_hex_escape(&mut self) -> Result<char, String> {
        if self.pos < self.cs.len() && self.cs[self.pos] == '{' {
            self.pos += 1;
            let start = self.pos;
            let mut val: u32 = 0;
            while self.pos < self.cs.len() && self.cs[self.pos] != '}' {
                let d = self.cs[self.pos].to_digit(16).ok_or_else(|| "invalid hex escape".to_string())?;
                val = val.checked_mul(16).and_then(|v| v.checked_add(d)).ok_or_else(|| "hex escape out of range".to_string())?;
                self.pos += 1;
            }
            if self.pos == start || self.pos >= self.cs.len() || self.cs[self.pos] != '}' {
                return Err("unterminated \\x{...} escape".into());
            }
            self.pos += 1;
            return char::from_u32(val).ok_or_else(|| "invalid Unicode code point in \\x{...}".into());
        }
        let mut val: u32 = 0;
        let mut k = 0;
        while k < 2 && self.pos < self.cs.len() {
            let Some(d) = self.cs[self.pos].to_digit(16) else { break };
            val = val * 16 + d;
            self.pos += 1;
            k += 1;
        }
        Ok(char::from_u32(val).unwrap_or('\0'))
    }

    fn parse_alt(&mut self) -> Result<BrNode, String> {
        self.parse_branches(false)
    }

    fn parse_branches(&mut self, reset: bool) -> Result<BrNode, String> {
        if self.depth >= 128 {
            return Err("regular expression nested too deeply".into());
        }
        let saved = (self.icase, self.extended, self.ungreedy, self.dup_names, self.multiline, self.dotall);
        self.depth += 1;
        let res = (|| {
            let base = self.groups;
            let mut branches = vec![self.parse_seq()?];
            let mut high = self.groups;
            while self.pos < self.cs.len() && self.cs[self.pos] == '|' {
                self.pos += 1;
                if reset { self.groups = base; }
                branches.push(self.parse_seq()?);
                high = high.max(self.groups);
            }
            self.groups = high;
            Ok(if branches.len() == 1 { branches.pop().unwrap() } else { BrNode::Alt(branches) })
        })();
        self.depth -= 1;
        (self.icase, self.extended, self.ungreedy, self.dup_names, self.multiline, self.dotall) = saved;
        res
    }

    fn parse_seq(&mut self) -> Result<BrNode, String> {
        let mut items = Vec::new();
        loop {
            self.skip_layout()?;
            if self.pos == self.cs.len() || matches!(self.cs[self.pos], '|' | ')') { break; }
            let group = self.cs[self.pos] == '(' && !self.cs[self.pos..].starts_with(&['(', '?', 'P', '=']);
            let mut atom = self.parse_atom()?;
            // Exact-literal accelerators must skip atoms with a local case override.
            if !group && self.icase != self.default_icase && matches!(atom, BrNode::Lit(_) | BrNode::Class { .. } | BrNode::Backref(_) | BrNode::NamedRef(_)) {
                atom = BrNode::Case(self.icase, Box::new(atom));
            }
            self.skip_layout()?;
            while self.pos < self.cs.len() {
                let (min, max) = match self.cs[self.pos] {
                    '*' => {
                        self.pos += 1;
                        (0, None)
                    }
                    '+' => {
                        self.pos += 1;
                        (1, None)
                    }
                    '?' => {
                        self.pos += 1;
                        (0, Some(1))
                    }
                    '{' => {
                        if let Some((min, max, next_pos)) = self.try_parse_brace() {
                            if max.is_some_and(|m| min > m) {
                                return Err("invalid interval".into());
                            }
                            self.pos = next_pos;
                            (min, max)
                        } else {
                            break;
                        }
                    }
                    _ => break,
                };
                self.skip_layout()?;
                let mut lazy = self.ungreedy;
                let mut possessive = false;
                if self.pcre && self.pos < self.cs.len() {
                    if self.cs[self.pos] == '?' {
                        lazy = !lazy;
                        self.pos += 1;
                    } else if self.cs[self.pos] == '+' {
                        lazy = false;
                        possessive = true;
                        self.pos += 1;
                    }
                }
                atom = BrNode::Rep { node: Box::new(atom), min, max, lazy };
                if possessive {
                    atom = BrNode::Atomic(Box::new(atom));
                }
                if self.pcre {
                    break;
                }
            }
            items.push(atom);
        }
        Ok(if items.len() == 1 { items.pop().unwrap() } else { BrNode::Seq(items) })
    }

    fn try_parse_brace(&self) -> Option<(usize, Option<usize>, usize)> {
        let mut j = self.pos + 1;
        let s1 = j;
        while j < self.cs.len() && self.cs[j].is_ascii_digit() {
            j += 1;
        }
        if j >= self.cs.len() || (j == s1 && (self.cs[j] != ',' || !self.cs.get(j + 1).is_some_and(char::is_ascii_digit))) {
            return None;
        }
        let min: usize = if j == s1 { 0 } else { self.cs[s1..j].iter().collect::<String>().parse().ok()? };
        if self.cs[j] == '}' {
            return Some((min, Some(min), j + 1));
        }
        if self.cs[j] != ',' {
            return None;
        }
        j += 1;
        let s2 = j;
        while j < self.cs.len() && self.cs[j].is_ascii_digit() {
            j += 1;
        }
        if j >= self.cs.len() || self.cs[j] != '}' {
            return None;
        }
        let max = if j == s2 {
            None
        } else {
            Some(self.cs[s2..j].iter().collect::<String>().parse().ok()?)
        };
        Some((min, max, j + 1))
    }

    fn parse_atom(&mut self) -> Result<BrNode, String> {
        let c = self.cs[self.pos];
        self.pos += 1;
        match c {
            '^' => Ok(BrNode::AnchorStart(self.multiline)),
            '$' => Ok(BrNode::AnchorEnd(self.multiline)),
            '.' => Ok(BrNode::Any(self.dotall)),
            '(' => {
                if self.pcre && self.pos < self.cs.len() && self.cs[self.pos] == '?' {
                    let kind = self.cs.get(self.pos + 1).copied();
                    match kind {
                        Some('&') | Some('P') if kind == Some('&') || self.cs.get(self.pos + 2) == Some(&'>') => {
                            self.pos += if kind == Some('&') { 2 } else { 3 };
                            return Ok(BrNode::NamedCall(self.group_name(')')?));
                        }
                        Some('-') if self.cs.get(self.pos + 2).is_some_and(char::is_ascii_digit) => {
                            self.pos += 2;
                            let start = self.pos;
                            while self.cs.get(self.pos).is_some_and(char::is_ascii_digit) { self.pos += 1; }
                            let n: usize = self.cs[start..self.pos].iter().collect::<String>().parse()
                                .map_err(|_| "invalid group number")?;
                            if n == 0 || n > self.groups || self.cs.get(self.pos) != Some(&')') {
                                return Err("invalid relative subpattern call".into());
                            }
                            self.pos += 1;
                            return Ok(BrNode::Call(self.groups + 1 - n));
                        }
                        Some('R' | '0'..='9') => {
                            self.pos += 1;
                            let start = self.pos;
                            if kind == Some('R') { self.pos += 1; }
                            else {
                                while self.cs.get(self.pos).is_some_and(char::is_ascii_digit) { self.pos += 1; }
                            }
                            if self.cs.get(self.pos) != Some(&')') { return Err("invalid subpattern call".into()); }
                            let id = if kind == Some('R') { 0 } else {
                                self.cs[start..self.pos].iter().collect::<String>().parse().map_err(|_| "invalid group number")?
                            };
                            self.pos += 1;
                            return Ok(BrNode::Call(id));
                        }
                        Some('(') => {
                            self.pos += 2;
                            let condition = if self.cs.get(self.pos) == Some(&'?')
                                && matches!(self.cs.get(self.pos + 1), Some('=' | '!'))
                            {
                                let want = self.cs[self.pos + 1] == '=';
                                self.pos += 2;
                                BrCondition::Assertion(want, Box::new(self.parse_alt()?))
                            } else {
                                let start = self.pos;
                                while self.cs.get(self.pos).is_some_and(|c| *c != ')') { self.pos += 1; }
                                let key: String = self.cs[start..self.pos].iter().collect();
                                if key == "R" {
                                    BrCondition::Recursion
                                } else if let Ok(id) = key.parse::<usize>() {
                                    if id == 0 { return Err("invalid condition group".into()); }
                                    BrCondition::Groups(vec![id])
                                } else {
                                    let name = key.strip_prefix('<').and_then(|s| s.strip_suffix('>'))
                                        .or_else(|| key.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
                                        .unwrap_or(&key);
                                    BrCondition::Groups(self.names.get(name).cloned().ok_or("unknown condition name")?)
                                }
                            };
                            if self.cs.get(self.pos) != Some(&')') { return Err("unterminated condition".into()); }
                            self.pos += 1;
                            if self.depth >= 128 { return Err("regular expression nested too deeply".into()); }
                            let saved = (self.icase, self.extended, self.ungreedy, self.dup_names, self.multiline, self.dotall);
                            self.depth += 1;
                            let yes = self.parse_seq()?;
                            let no = if self.cs.get(self.pos) == Some(&'|') {
                                self.pos += 1;
                                self.parse_seq()?
                            } else { BrNode::Seq(vec![]) };
                            self.depth -= 1;
                            (self.icase, self.extended, self.ungreedy, self.dup_names, self.multiline, self.dotall) = saved;
                            if self.cs.get(self.pos) != Some(&')') { return Err("invalid conditional".into()); }
                            self.pos += 1;
                            return Ok(BrNode::Conditional(condition, Box::new(yes), Box::new(no)));
                        }
                        Some('i' | 'm' | 's' | 'x' | 'U' | 'J' | '-') => {
                            let saved = (self.icase, self.extended, self.ungreedy, self.dup_names, self.multiline, self.dotall);
                            self.pos += 1;
                            let mut enable = true;
                            while let Some(&flag) = self.cs.get(self.pos) {
                                match flag {
                                    'i' => self.icase = enable,
                                    'm' => self.multiline = enable,
                                    's' => self.dotall = enable,
                                    'x' => self.extended = enable,
                                    'U' => self.ungreedy = enable,
                                    'J' => self.dup_names = enable,
                                    '-' if enable => enable = false,
                                    _ => break,
                                }
                                self.pos += 1;
                            }
                            match self.cs.get(self.pos) {
                                Some(')') => {
                                    self.pos += 1;
                                    return Ok(BrNode::Seq(Vec::new()));
                                }
                                Some(':') => self.pos += 1,
                                _ => return Err("unsupported PCRE flags".into()),
                            }
                            let inner = self.parse_alt()?;
                            (self.icase, self.extended, self.ungreedy, self.dup_names, self.multiline, self.dotall) = saved;
                            if self.cs.get(self.pos) != Some(&')') { return Err("unmatched '('".into()); }
                            self.pos += 1;
                            return Ok(inner);
                        }
                        Some('P') if self.cs.get(self.pos + 2) == Some(&'=') => {
                            self.pos += 3;
                            return self.named_ref(')');
                        }
                        Some(':' | '>' | '|') => {
                            self.pos += 2;
                            let inner = self.parse_branches(kind == Some('|'))?;
                            if self.pos >= self.cs.len() || self.cs[self.pos] != ')' {
                                return Err("unmatched '('".into());
                            }
                            self.pos += 1;
                            return Ok(if kind == Some('>') { BrNode::Atomic(Box::new(inner)) } else { inner });
                        }
                        Some('=') | Some('!') => {
                            let want = kind == Some('=');
                            self.pos += 2;
                            let inner = self.parse_alt()?;
                            if self.pos >= self.cs.len() || self.cs[self.pos] != ')' {
                                return Err("unmatched '('".into());
                            }
                            self.pos += 1;
                            return Ok(BrNode::Lookahead(want, Box::new(inner)));
                        }
                        Some('<') if matches!(self.cs.get(self.pos + 2), Some('=' | '!')) => {
                            let want = self.cs[self.pos + 2] == '=';
                            self.pos += 3;
                            let inner = self.parse_alt()?;
                            if self.cs.get(self.pos) != Some(&')') { return Err("unmatched '('".into()); }
                            self.pos += 1;
                            return Ok(BrNode::Lookbehind(want, Box::new(inner)));
                        }
                        Some('<' | 'P') => {
                            if kind == Some('P') {
                                self.pos += 1;
                                if self.cs.get(self.pos + 1) != Some(&'<') {
                                    return Err("unsupported PCRE group syntax".into());
                                }
                            }
                            self.pos += 2;
                            let name = self.group_name('>')?;
                            let ids = self.names.entry(name).or_default();
                            let id = self.groups + 1;
                            if !ids.contains(&id) {
                                if !ids.is_empty() && !self.dup_names { return Err("duplicate capture name".into()); }
                                ids.push(id);
                            }
                        }
                        _ => return Err("unsupported PCRE group syntax".into()),
                    }
                }
                self.groups += 1;
                let idx = self.groups;
                let inner = self.parse_alt()?;
                if self.pos >= self.cs.len() || self.cs[self.pos] != ')' {
                    return Err("unmatched '('".into());
                }
                self.pos += 1;
                Ok(BrNode::Group(idx, Box::new(inner)))
            }
            '[' => self.parse_bracket(),
            '\\' => {
                if self.pos >= self.cs.len() {
                    return Err("trailing backslash".into());
                }
                let n = self.cs[self.pos];
                self.pos += 1;
                match n {
                    'k' if self.pcre && self.cs.get(self.pos) == Some(&'<') => {
                        self.pos += 1;
                        self.named_ref('>')
                    }
                    'G' if self.pcre => Ok(BrNode::SearchStart),
                    'A' if self.pcre => Ok(BrNode::BufferStart),
                    'z' if self.pcre => Ok(BrNode::BufferEnd),
                    'Z' if self.pcre => Ok(BrNode::FinalEnd),
                    'e' if self.pcre => Ok(BrNode::Lit('\x1b')),
                    'R' if self.pcre => Ok(BrNode::Newline),
                    'h' | 'H' | 'v' | 'V' if self.pcre => Ok(BrNode::Class {
                        neg: n.is_ascii_uppercase(), ranges: Self::space_ranges(n), classes: vec![], raw_bytes: vec![],
                    }),
                    'p' | 'P' if self.pcre => Ok(BrNode::Class {
                        neg: false, ranges: vec![], classes: vec![self.property(n)?], raw_bytes: vec![],
                    }),
                    '0'..='9' if self.pcre => {
                        let start = self.pos - 1;
                        let mut end = self.pos;
                        while self.cs.get(end).is_some_and(char::is_ascii_digit) { end += 1; }
                        let id = self.cs[start..end].iter().collect::<String>().parse::<usize>().unwrap_or(usize::MAX);
                        if n != '0' && id <= self.groups {
                            self.pos = end;
                            Ok(BrNode::Backref(id))
                        } else if n == '0' || (id >= 10 && n <= '7') {
                            let ch = self.octal_escape(n);
                            if self.c_locale && (128..=255).contains(&(ch as u32)) {
                                Ok(BrNode::RawByte(ch as u8))
                            } else {
                                Ok(BrNode::Lit(ch))
                            }
                        } else {
                            Err(format!("invalid backreference \\{}", id))
                        }
                    }
                    '1'..='9' => {
                        let idx = (n as u8 - b'0') as usize;
                        if idx > self.groups {
                            return Err(format!("invalid backreference \\{}", idx));
                        }
                        Ok(BrNode::Backref(idx))
                    }
                    '`' if !self.pcre => Ok(BrNode::BufferStart),
                    '\'' if !self.pcre => Ok(BrNode::BufferEnd),
                    '<' if !self.pcre => Ok(BrNode::WordStart),
                    '>' if !self.pcre => Ok(BrNode::WordEnd),
                    'b' => Ok(BrNode::WordBound(true)),
                    'B' => Ok(BrNode::WordBound(false)),
                    'd' | 'D' if self.pcre => Ok(BrNode::Class {
                        neg: n == 'D', ranges: vec![('0', '9')], classes: vec![], raw_bytes: vec![],
                    }),
                    'w' => if self.pcre {
                        Ok(BrNode::Class { neg: false, ranges: vec![('0', '9'), ('A', 'Z'), ('a', 'z'), ('_', '_')], classes: vec![], raw_bytes: vec![] })
                    } else {
                        Ok(BrNode::Class { neg: false, ranges: vec![], classes: vec![PosixCls::Word], raw_bytes: vec![] })
                    },
                    'W' => if self.pcre {
                        Ok(BrNode::Class { neg: true, ranges: vec![('0', '9'), ('A', 'Z'), ('a', 'z'), ('_', '_')], classes: vec![], raw_bytes: vec![] })
                    } else {
                        Ok(BrNode::Class { neg: true, ranges: vec![], classes: vec![PosixCls::Word], raw_bytes: vec![] })
                    },
                    's' => if self.pcre {
                        Ok(BrNode::Class { neg: false, ranges: vec![(' ', ' '), ('\t', '\r')], classes: vec![], raw_bytes: vec![] })
                    } else {
                        Ok(BrNode::Class { neg: false, ranges: vec![], classes: vec![PosixCls::Space], raw_bytes: vec![] })
                    },
                    'S' => if self.pcre {
                        Ok(BrNode::Class { neg: true, ranges: vec![(' ', ' '), ('\t', '\r')], classes: vec![], raw_bytes: vec![] })
                    } else {
                        Ok(BrNode::Class { neg: true, ranges: vec![], classes: vec![PosixCls::Space], raw_bytes: vec![] })
                    },
                    't' if self.pcre => Ok(BrNode::Lit('\t')),
                    'n' if self.pcre => Ok(BrNode::Lit('\n')),
                    'r' if self.pcre => Ok(BrNode::Lit('\r')),
                    'x' if self.pcre => Ok(BrNode::Lit(self.parse_hex_escape()?)),
                    'K' if self.pcre => Ok(BrNode::ResetStart),
                    other if other == crate::shell::RAW_BYTE_ESC => {
                        if self.pos < self.cs.len() && (0x10FF7F..=0x10FFFF).contains(&(self.cs[self.pos] as u32)) {
                            let nx = self.cs[self.pos];
                            self.pos += 1;
                            Ok(BrNode::Lit(nx))
                        } else {
                            Ok(BrNode::Lit(other))
                        }
                    }
                    other if (0x10FF80..=0x10FFFF).contains(&(other as u32)) => {
                        Ok(BrNode::RawByte((other as u32 - crate::shell::RAW_BYTE_BASE) as u8))
                    }
                    other => Ok(BrNode::Lit(other)),
                }
            }
            other if other == crate::shell::RAW_BYTE_ESC => {
                if self.pos < self.cs.len() && (0x10FF7F..=0x10FFFF).contains(&(self.cs[self.pos] as u32)) {
                    let nx = self.cs[self.pos];
                    self.pos += 1;
                    Ok(BrNode::Lit(nx))
                } else {
                    Ok(BrNode::Lit(other))
                }
            }
            other if (0x10FF80..=0x10FFFF).contains(&(other as u32)) => {
                Ok(BrNode::RawByte((other as u32 - crate::shell::RAW_BYTE_BASE) as u8))
            }
            other => Ok(BrNode::Lit(other)),
        }
    }

    fn property(&mut self, kind: char) -> Result<PosixCls, String> {
        let mut neg = kind == 'P';
        let name = if self.cs.get(self.pos) == Some(&'{') {
            self.pos += 1;
            if self.cs.get(self.pos) == Some(&'^') {
                neg = !neg;
                self.pos += 1;
            }
            let start = self.pos;
            while self.cs.get(self.pos).is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, '_' | '&')) {
                self.pos += 1;
            }
            if self.cs.get(self.pos) != Some(&'}') { return Err("invalid Unicode property".into()); }
            self.pos += 1;
            self.cs[start..self.pos - 1].iter().collect::<String>()
        } else {
            let ch = self.cs.get(self.pos).ok_or("missing Unicode property")?;
            self.pos += 1;
            ch.to_string()
        };
        // Bit positions follow unicode_category. The two high bits denote
        // underscore and Unicode whitespace in PCRE's extended properties.
        use UnicodeProperty::Categories;
        let normalized = name.replace('_', "").to_ascii_lowercase();
        let prop = match normalized.as_str() {
            "lu" => Categories(1), "ll" => Categories(2), "lt" => Categories(4),
            "lm" => Categories(8), "lo" => Categories(16), "l" | "letter" => Categories(31),
            "l&" | "lc" | "casedletter" => Categories(7),
            "nd" => Categories(32), "n" | "number" => Categories(32 | 64),
            "p" | "punctuation" => Categories(128), "s" | "symbol" => Categories(256),
            "z" | "separator" => Categories(512), "c" | "other" => Categories(1024),
            "m" | "mark" => Categories(2048),
            "xan" => Categories(127), "xwd" => Categories(127 | (1 << 14)),
            "xsp" => Categories(1 << 15),
            "ascii" => UnicodeProperty::Ascii,
            "any" => UnicodeProperty::Any,
            "assigned" => UnicodeProperty::Assigned,
            script => UnicodeProperty::Script(script_boundaries(script)
                .ok_or_else(|| format!("unknown Unicode property '{}'", name))?),
        };
        Ok(PosixCls::Property(prop, neg))
    }

    fn read_bracket_atom(&mut self) -> Result<Result<char, u8>, String> {
        let c = self.cs[self.pos];
        if c == crate::shell::RAW_BYTE_ESC {
            if self.pos + 1 < self.cs.len() && (0x10FF7F..=0x10FFFF).contains(&(self.cs[self.pos + 1] as u32)) {
                let nx = self.cs[self.pos + 1];
                self.pos += 2;
                return Ok(Ok(nx));
            }
            self.pos += 1;
            return Ok(Ok(c));
        }
        if (0x10FF80..=0x10FFFF).contains(&(c as u32)) {
            self.pos += 1;
            return Ok(Err((c as u32 - crate::shell::RAW_BYTE_BASE) as u8));
        }
        if self.pcre && c == '\\' && self.pos + 1 < self.cs.len() {
            let esc = self.cs[self.pos + 1];
            if esc == crate::shell::RAW_BYTE_ESC
                && self.pos + 2 < self.cs.len()
                && (0x10FF7F..=0x10FFFF).contains(&(self.cs[self.pos + 2] as u32))
            {
                let nx = self.cs[self.pos + 2];
                self.pos += 3;
                return Ok(Ok(nx));
            }
            if (0x10FF80..=0x10FFFF).contains(&(esc as u32)) {
                self.pos += 2;
                return Ok(Err((esc as u32 - crate::shell::RAW_BYTE_BASE) as u8));
            }
            self.pos += 2;
            if self.pcre {
                let ch = match esc {
                    't' => '\t',
                    'n' => '\n',
                    'r' => '\r',
                    'x' => self.parse_hex_escape()?,
                    'e' => '\x1b',
                    '0'..='7' => {
                        let ch = self.octal_escape(esc);
                        if self.c_locale && (128..=255).contains(&(ch as u32)) {
                            return Ok(Err(ch as u8));
                        }
                        ch
                    }
                    'p' | 'P' => return Err("invalid range endpoint".into()),
                    other => other,
                };
                return Ok(Ok(ch));
            }
            return Ok(Ok(esc));
        }
        self.pos += 1;
        Ok(Ok(c))
    }

    fn parse_bracket(&mut self) -> Result<BrNode, String> {
        let mut neg = false;
        if self.pos < self.cs.len() && self.cs[self.pos] == '^' {
            neg = true;
            self.pos += 1;
        }
        let mut ranges = Vec::new();
        let mut classes = Vec::new();
        let mut raw_bytes = Vec::new();
        let mut first = true;
        while self.pos < self.cs.len() {
            let c = self.cs[self.pos];
            if c == ']' && !first {
                self.pos += 1;
                if neg && !self.pcre && !self.dotall {
                    ranges.push(('\n', '\n'));
                }
                return Ok(BrNode::Class { neg, ranges, classes, raw_bytes });
            }
            first = false;
            if c == '[' && self.pos + 1 < self.cs.len() && self.cs[self.pos + 1] == ':' {
                let mut k = self.pos + 2;
                while k + 1 < self.cs.len() && !(self.cs[k] == ':' && self.cs[k + 1] == ']') {
                    k += 1;
                }
                if k + 1 < self.cs.len() {
                    let name: String = self.cs[self.pos + 2..k].iter().collect();
                    if let Some(cls) = PosixCls::from_name(&name) {
                        classes.push(cls);
                    }
                    self.pos = k + 2;
                    continue;
                }
            }
            if self.pcre && c == '\\' {
                if let Some(&kind @ ('p' | 'P')) = self.cs.get(self.pos + 1) {
                    self.pos += 2;
                    classes.push(self.property(kind)?);
                    continue;
                }
                if let Some(&kind @ ('h' | 'v' | 'H' | 'V')) = self.cs.get(self.pos + 1) {
                    let set = Self::space_ranges(kind);
                    if kind.is_ascii_lowercase() { ranges.extend(set); }
                    else {
                        let mut start = '\0';
                        for (lo, hi) in set {
                            ranges.push((start, char::from_u32(lo as u32 - 1).unwrap()));
                            start = char::from_u32(hi as u32 + 1).unwrap();
                        }
                        ranges.push((start, char::MAX));
                    }
                    self.pos += 2;
                    continue;
                }
            }
            let start_atom = self.read_bracket_atom()?;
            if self.pos + 1 < self.cs.len() && self.cs[self.pos] == '-' && self.cs[self.pos + 1] != ']' {
                self.pos += 1;
                let end_atom = self.read_bracket_atom()?;
                match (start_atom, end_atom) {
                    (Ok(lo), Ok(hi)) => ranges.push((lo, hi)),
                    (Err(lo), Err(hi)) => {
                        for b in lo..=hi {
                            raw_bytes.push(b);
                        }
                    }
                    (a, b) => {
                        match a {
                            Ok(ch) => ranges.push((ch, ch)),
                            Err(rb) => raw_bytes.push(rb),
                        }
                        match b {
                            Ok(ch) => ranges.push((ch, ch)),
                            Err(rb) => raw_bytes.push(rb),
                        }
                    }
                }
            } else {
                match start_atom {
                    Ok(ch) => ranges.push((ch, ch)),
                    Err(rb) => raw_bytes.push(rb),
                }
            }
        }
        Err("unmatched '['".into())
    }
}

/// Decode one character (or raw byte fallback) at `pos` in `hay`, returning `(char, byte_len)`.
#[inline]
pub(super) fn next_unit(hay: &[u8], pos: usize) -> Option<(char, usize)> {
    if pos >= hay.len() {
        return None;
    }
    let b = hay[pos];
    if b < 0x80 {
        return Some((b as char, 1));
    }
    let max_len = (hay.len() - pos).min(4);
    for len in 2..=max_len {
        if let Ok(s) = std::str::from_utf8(&hay[pos..pos + len]) {
            if let Some(ch) = s.chars().next() {
                return Some((ch, ch.len_utf8()));
            }
        }
    }
    Some((b as char, 1))
}

#[inline]
fn prev_is_word(hay: &[u8], pos: usize, ascii_only: bool, raw_boundary: bool) -> bool {
    if pos == 0 {
        return false;
    }
    let b = hay[pos - 1];
    if b < 0x80 {
        return b.is_ascii_alphanumeric() || b == b'_';
    }
    if ascii_only {
        return false;
    }
    let start = pos.saturating_sub(4);
    for s in start..pos {
        if let Ok(st) = std::str::from_utf8(&hay[s..pos]) {
            if let Some(ch) = st.chars().last() {
                return ch.is_alphanumeric() || ch == '_';
            }
        }
    }
    // No UTF-8 character ends here. Mirror next_unit's one-byte
    // fallback for a boundary assertion, independently of grep -w.
    raw_boundary && (b as char).is_alphabetic()
}

#[inline]
fn cur_is_word(hay: &[u8], pos: usize, ascii_only: bool, raw_boundary: bool) -> bool {
    if ascii_only {
        return hay.get(pos).is_some_and(|&b| b.is_ascii_alphanumeric() || b == b'_');
    }
    match next_unit(hay, pos) {
        Some((c, 1)) if raw_boundary && !c.is_ascii() => c.is_alphabetic(),
        Some((c, _)) => c.is_alphanumeric() || c == '_',
        None => false,
    }
}

#[inline]
fn chars_eq(a: char, b: char, icase: bool) -> bool {
    if a == b {
        true
    } else if icase {
        a.to_lowercase().eq(b.to_lowercase())
    } else {
        false
    }
}

#[inline]
fn bytes_eq_icase(a: &[u8], b: &[u8], icase: bool, c_locale: bool) -> bool {
    if !icase {
        return a == b;
    }
    if c_locale { return a.eq_ignore_ascii_case(b); }
    if let (Ok(sa), Ok(sb)) = (std::str::from_utf8(a), std::str::from_utf8(b)) {
        sa.chars().count() == sb.chars().count()
            && sa.chars().zip(sb.chars()).all(|(x, y)| chars_eq(x, y, true))
    } else {
        a.eq_ignore_ascii_case(b)
    }
}

const BACKREF_STEP_LIMIT: usize = 2_000_000;
const PCRE_DEPTH_LIMIT: usize = 256;

#[derive(Clone, Copy)]
enum BrUndo {
    CapStart(usize, usize),
    Cap(usize, Option<(usize, usize)>),
    Rep(usize, usize, usize),
    ResetStart(Option<usize>),
    // A completed subroutine has already restored all its own registers.
    Returned(usize),
}

#[derive(Clone, Copy)]
struct BrChoice {
    call: usize,
    pc: usize,
    pos: usize,
    trail_len: usize,
}

#[derive(Clone, Copy)]
struct BrCall {
    id: usize,
    parent: usize,
    return_pc: usize,
    trail_len: usize,
    depth: usize,
}

#[derive(Default)]
struct BrFrame {
    caps: Vec<Option<(usize, usize)>>,
    cap_starts: Vec<usize>,
    reps: Vec<usize>,
    rep_pos: Vec<usize>,
    trail: Vec<BrUndo>,
    choices: Vec<BrChoice>,
    best_caps: Vec<Option<(usize, usize)>>,
    reset_start: Option<usize>,
    best_reset_start: Option<usize>,
    depth: usize,
    calls: Vec<BrCall>,
}

impl BrFrame {
    // Return the inverse operation as well, so a successful subroutine can
    // restore the caller's registers without discarding its own alternatives.
    fn restore(&mut self, change: BrUndo) -> BrUndo {
        use std::mem::replace;
        match change {
            BrUndo::CapStart(i, v) => BrUndo::CapStart(i, replace(&mut self.cap_starts[i], v)),
            BrUndo::Cap(i, v) => BrUndo::Cap(i, replace(&mut self.caps[i], v)),
            BrUndo::Rep(i, c, p) => BrUndo::Rep(i, replace(&mut self.reps[i], c), replace(&mut self.rep_pos[i], p)),
            BrUndo::ResetStart(v) => BrUndo::ResetStart(replace(&mut self.reset_start, v)),
            BrUndo::Returned(_) => change,
        }
    }

    fn backtrack(&mut self) -> Option<BrChoice> {
        let ch = self.choices.pop()?;
        while self.trail.len() > ch.trail_len {
            let change = self.trail.pop().unwrap();
            self.restore(change);
        }
        Some(ch)
    }

    fn return_from(&mut self, start: usize) {
        let mut i = self.trail.len();
        while i > start {
            i -= 1;
            if let BrUndo::Returned(previous) = self.trail[i] {
                i = previous;
            } else if !matches!(self.trail[i], BrUndo::ResetStart(_)) {
                // \K changes the whole match. Only backtracking undoes it.
                let inverse = self.restore(self.trail[i]);
                self.trail.push(inverse);
            }
        }
        self.trail.push(BrUndo::Returned(start));
    }
}

struct BrFrameGuard(Option<BrFrame>);

thread_local! {
    static BR_FRAME_POOL: std::cell::Cell<Vec<BrFrame>> = const { std::cell::Cell::new(Vec::new()) };
}

impl BrFrameGuard {
    #[inline]
    fn take(ncaps: usize, nreps: usize) -> Self {
        let mut frame = BR_FRAME_POOL.with(|c| {
            let mut pool = c.take();
            let f = pool.pop();
            c.set(pool);
            f
        }).unwrap_or_default();
        frame.depth = 0;
        frame.caps.resize(ncaps, None);
        frame.cap_starts.resize(ncaps, 0);
        frame.reps.resize(nreps, 0);
        frame.rep_pos.resize(nreps, usize::MAX);
        Self(Some(frame))
    }
    #[inline]
    fn get_mut(&mut self) -> &mut BrFrame {
        self.0.as_mut().unwrap()
    }
}

impl Drop for BrFrameGuard {
    #[inline]
    fn drop(&mut self) {
        if let Some(frame) = self.0.take() {
            BR_FRAME_POOL.with(|c| {
                let mut pool = c.take();
                if pool.len() < 8 {
                    pool.push(frame);
                }
                c.set(pool);
            });
        }
    }
}

impl BackrefRegex {
    pub(super) fn compile_grep_ere(ere: &str, icase: bool, c_locale: bool, pcre: bool) -> Result<Self, String> {
        let mut re = Self::compile_ere(ere, icase, c_locale, pcre)?;
        re.raw_boundary = !pcre && !c_locale && has_word_boundary(ere);
        Ok(re)
    }

    pub(crate) fn compile_ere(ere: &str, icase: bool, c_locale: bool, pcre: bool) -> Result<Self, String> {
        BrParser::parse(ere, icase, None, pcre, c_locale)
    }

    #[inline]
    fn advance(&self, hay: &[u8], pos: usize) -> Option<usize> {
        if self.c_locale {
            (pos < hay.len()).then_some(pos + 1)
        } else {
            next_unit(hay, pos).map(|(_, adv)| pos + adv)
        }
    }

    #[inline]
    pub(crate) fn best_req_finder(&self) -> Option<&memchr::memmem::Finder<'static>> {
        self.req_finders
            .first()
            .map(|(f, _)| f)
            .or_else(|| self.prefix_lit.as_ref().map(|(f, _)| f))
    }

    #[inline]
    fn check_req_finders(&self, hay: &[u8], start: usize) -> bool {
        for (finder, from_start) in &self.req_finders {
            let slice = if *from_start { &hay[start..] } else { hay };
            if finder.find(slice).is_none() {
                return false;
            }
        }
        true
    }

    pub(crate) fn find_span_at(&self, hay: &[u8], start: usize, word: bool, longest: bool) -> Result<Option<(usize, usize)>, String> {
        if start > hay.len() {
            return Ok(None);
        }
        if self.anchored_start && !self.multiline && start > 0 {
            return Ok(None);
        }
        if !self.check_req_finders(hay, start) {
            return Ok(None);
        }
        let mut steps = 0usize;
        let ncaps = self.num_groups + 1;
        let want_longest = longest && !self.pcre;

        if self.anchored_start && !self.multiline {
            if let Some((ref pf, 0)) = self.prefix_lit {
                if !hay.starts_with(pf.needle()) {
                    return Ok(None);
                }
            }
            if word && prev_is_word(hay, 0, self.pcre, false) {
                return Ok(None);
            }
            let mut fg = BrFrameGuard::take(ncaps, self.num_reps);
            let f = fg.get_mut();
            return Ok(self.exec_at(hay, start, 0, 0, None, word, want_longest, false, &mut steps, f)?.map(|end| (f.reset_start.unwrap_or(0), end)));
        }

        let mut fg = BrFrameGuard::take(ncaps, self.num_reps);
        let f = fg.get_mut();

        if let Some((ref pf, off)) = self.prefix_lit {
            let mut search = start.saturating_sub(off);
            while search <= hay.len() {
                let Some(rel) = pf.find(&hay[search..]) else {
                    return Ok(None);
                };
                let hit = search + rel;
                search = hit + 1;
                let pos = hit + off;
                if pos < start {
                    continue;
                }
                if pos > hay.len() {
                    return Ok(None);
                }
                if (!self.anchored_start || pos == 0 || (self.multiline && hay[pos - 1] == b'\n'))
                    && (!word || !prev_is_word(hay, pos, self.pcre || self.c_locale, false))
                {
                    if let Some(end) = self.exec_at(hay, start, pos, 0, None, word, want_longest, false, &mut steps, f)? {
                        return Ok(Some((f.reset_start.unwrap_or(pos), end)));
                    }
                }
            }
            return Ok(None);
        }

        let mut pos = start;
        loop {
            if (!self.anchored_start || pos == 0 || (self.multiline && hay[pos - 1] == b'\n'))
                && (!word || !prev_is_word(hay, pos, self.pcre || self.c_locale, false))
            {
                if let Some(end) = self.exec_at(hay, start, pos, 0, None, word, want_longest, false, &mut steps, f)? {
                    return Ok(Some((f.reset_start.unwrap_or(pos), end)));
                }
            }
            if pos >= hay.len() {
                return Ok(None);
            }
            let Some(next) = self.advance(hay, pos) else {
                return Ok(None);
            };
            pos = next;
        }
    }

    pub(crate) fn full_span(&self, hay: &[u8]) -> Result<Option<(usize, usize)>, String> {
        if !self.check_req_finders(hay, 0) {
            return Ok(None);
        }
        if let Some((ref pf, 0)) = self.prefix_lit {
            if !hay.starts_with(pf.needle()) {
                return Ok(None);
            }
        }
        let mut steps = 0usize;
        let ncaps = self.num_groups + 1;
        let mut fg = BrFrameGuard::take(ncaps, self.num_reps);
        let f = fg.get_mut();
        Ok(self.exec_at(hay, 0, 0, 0, Some(hay.len()), false, false, false, &mut steps, f)?
            .map(|end| (f.reset_start.unwrap_or(0).min(end), end)))
    }

    /// Iterative heap-backed backtracking VM for patterns with `\1..\9` or PCRE lookaround.
    /// Uses O(1) native call stack regardless of input line length and reports an explicit
    /// error when the backtracking step budget (2,000,000 steps) is exceeded.
    pub(crate) fn find_at(&self, hay: &[u8], start: usize) -> Result<Option<Vec<Option<(usize, usize)>>>, String> {
        if start > hay.len() {
            return Ok(None);
        }
        if self.anchored_start && !self.multiline && start > 0 {
            return Ok(None);
        }
        if !self.check_req_finders(hay, start) {
            return Ok(None);
        }
        let mut steps = 0usize;
        let ncaps = self.num_groups + 1;
        let mut fg = BrFrameGuard::take(ncaps, self.num_reps);
        let f = fg.get_mut();

        if self.anchored_start && !self.multiline {
            if let Some((ref pf, 0)) = self.prefix_lit {
                if !hay.starts_with(pf.needle()) {
                    return Ok(None);
                }
            }
            if let Some(end) = self.exec_at(hay, start, 0, 0, None, false, !self.pcre, false, &mut steps, f)? {
                let mut out = f.caps.clone();
                out[0] = Some((0, end));
                return Ok(Some(out));
            }
            return Ok(None);
        }

        if let Some((ref pf, off)) = self.prefix_lit {
            let mut search = start.saturating_sub(off);
            while search <= hay.len() {
                let Some(rel) = pf.find(&hay[search..]) else {
                    return Ok(None);
                };
                let hit = search + rel;
                search = hit + 1;
                let pos = hit + off;
                if pos < start {
                    continue;
                }
                if pos > hay.len() {
                    return Ok(None);
                }
                if !self.anchored_start || pos == 0 || hay[pos - 1] == b'\n' {
                    if let Some(end) = self.exec_at(hay, start, pos, 0, None, false, !self.pcre, false, &mut steps, f)? {
                        let mut out = f.caps.clone();
                        out[0] = Some((pos, end));
                        return Ok(Some(out));
                    }
                }
            }
            return Ok(None);
        }

        let mut pos = start;
        loop {
            if !self.anchored_start || pos == 0 || hay[pos - 1] == b'\n' {
                if let Some(end) = self.exec_at(hay, start, pos, 0, None, false, !self.pcre, false, &mut steps, f)? {
                    let mut out = f.caps.clone();
                    out[0] = Some((pos, end));
                    return Ok(Some(out));
                }
            }
            if pos >= hay.len() {
                return Ok(None);
            }
            let Some(next) = self.advance(hay, pos) else {
                return Ok(None);
            };
            pos = next;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn exec_at(
        &self,
        hay: &[u8],
        search_start: usize,
        start_pos: usize,
        start_pc: usize,
        require_end_at: Option<usize>,
        require_word_end: bool,
        longest: bool,
        preserve_caps: bool,
        steps: &mut usize,
        f: &mut BrFrame,
    ) -> Result<Option<usize>, String> {
        // Count lookarounds too, since they can call the entire pattern again.
        if f.depth > PCRE_DEPTH_LIMIT { return Ok(None); }
        if !preserve_caps {
            f.caps.fill(None);
            f.cap_starts.fill(0);
        }
        f.reps.fill(0);
        f.rep_pos.fill(usize::MAX);
        f.trail.clear();
        f.choices.clear();
        f.calls.clear();
        // Calls live on the heap. Each choice remembers its continuation,
        // allowing backtracking into a returned group without Rust recursion.
        let mut call = usize::MAX;
        f.reset_start = None;
        f.best_reset_start = None;

        let mut pc = start_pc;
        let mut pos = start_pos;
        let mut best_end: Option<usize> = None;
        f.best_caps.clear();

        loop {
            *steps += 1;
            if *steps >= BACKREF_STEP_LIMIT {
                return Err("regular expression backtracking limit exceeded".into());
            }
            let prune = require_end_at.is_some_and(|end| pos > end);
            if !prune {
                if let Some(&frame) = f.calls.get(call) {
                    let returning = match self.prog[pc] {
                        BrInst::Match => frame.id == 0,
                        BrInst::GroupEnd(id) => id == frame.id,
                        _ => false,
                    };
                    if returning {
                        f.return_from(frame.trail_len);
                        pc = frame.return_pc;
                        call = frame.parent;
                        continue;
                    }
                }
                match self.prog[pc] {
                    BrInst::Match => {
                        if require_end_at.map_or(true, |end| pos == end)
                            && (!require_word_end || !cur_is_word(hay, pos, self.pcre || self.c_locale, false))
                        {
                            if !longest {
                                return Ok(Some(pos));
                            }
                            if best_end.map_or(true, |be| pos > be) {
                                best_end = Some(pos);
                                f.best_caps.clear();
                                f.best_caps.extend_from_slice(&f.caps);
                                f.best_reset_start = f.reset_start;
                            }
                        }
                    }
                    BrInst::Newline => {
                        if hay[pos..].starts_with(b"\r\n") {
                            pos += 2;
                            pc += 1;
                            continue;
                        }
                        if let Some((ch, len)) = next_unit(hay, pos) {
                            if matches!(ch, '\n'..='\r' | '\u{85}' | '\u{2028}' | '\u{2029}') {
                                pos += len;
                                pc += 1;
                                continue;
                            }
                        }
                    }
                    BrInst::Recursing(no) => {
                        pc = if call != usize::MAX { pc + 1 } else { no };
                        continue;
                    }
                    BrInst::Conditional(ref ids, no) => {
                        pc = if ids.iter().any(|&id| f.caps[id].is_some()) { pc + 1 } else { no };
                        continue;
                    }
                    BrInst::Call(id) => {
                        let entry = self.entries[id];
                        let depth = f.calls.get(call).map_or(f.depth, |c| c.depth) + 1;
                        if depth <= PCRE_DEPTH_LIMIT {
                            f.calls.push(BrCall {
                                id, parent: call, return_pc: pc + 1, trail_len: f.trail.len(), depth,
                            });
                            call = f.calls.len() - 1;
                            pc = entry;
                            continue;
                        }
                    }
                    BrInst::Jump(t) => {
                        pc = t;
                        continue;
                    }
                    BrInst::Split(a, b) => {
                        f.choices.push(BrChoice { call, pc: b, pos, trail_len: f.trail.len() });
                        pc = a;
                        continue;
                    }
                    // Reuse a repetition slot to save the choice stack depth.
                    // Commit alternatives inside the group only after it succeeds.
                    BrInst::AtomicStart(slot) => {
                        if call != usize::MAX {
                            f.trail.push(BrUndo::Rep(slot, f.reps[slot], f.rep_pos[slot]));
                        }
                        f.reps[slot] = f.choices.len();
                        pc += 1;
                        continue;
                    }
                    BrInst::AtomicEnd(slot) => {
                        f.choices.truncate(f.reps[slot]);
                        pc += 1;
                        continue;
                    }
                    BrInst::RepInit(slot) => {
                        f.trail.push(BrUndo::Rep(slot, f.reps[slot], f.rep_pos[slot]));
                        f.reps[slot] = 0;
                        f.rep_pos[slot] = usize::MAX;
                        pc += 1;
                        continue;
                    }
                    BrInst::RepStep { slot, min, max, lazy, body, exit } => {
                        let count = f.reps[slot];
                        // Fast tight loop for terminal greedy ASCII character-class runs (`[0-9]+`, `[a-z]*`, etc.).
                        if count == 0
                            && !lazy && call == usize::MAX
                            && max.is_none()
                            && !require_word_end
                            && require_end_at.is_none()
                            && matches!(self.prog.get(body + 1), Some(BrInst::Jump(j)) if *j == pc)
                            && matches!(self.prog.get(exit), Some(BrInst::Match))
                        {
                            if let Some(&BrInst::Class(cid)) = self.prog.get(body) {
                                let cls = &self.classes[cid];
                                let mut p = pos;
                                let mut n = 0usize;
                                while p < hay.len() {
                                    let b0 = hay[p];
                                    if b0 >= 0x80 {
                                        break;
                                    }
                                    if cls.matches_ascii(b0) {
                                        p += 1;
                                        n += 1;
                                    } else {
                                        break;
                                    }
                                }
                                // Only take the direct jump if the run stopped at EOF or an ASCII non-match
                                // (if a non-ASCII byte was hit, fall through to the general Unicode loop).
                                if p == hay.len() || hay[p] < 0x80 {
                                    if n >= min {
                                        pos = p;
                                        pc = exit;
                                        continue;
                                    } else if let Some(ch) = f.backtrack() {
                                        call = ch.call;
                                        pc = ch.pc;
                                        pos = ch.pos;
                                        continue;
                                    } else {
                                        if let Some(be) = best_end {
                                            f.caps.copy_from_slice(&f.best_caps);
                                            f.reset_start = f.best_reset_start;
                                            return Ok(Some(be));
                                        }
                                        return Ok(None);
                                    }
                                }
                            }
                        }
                        // SIMD fast-skip/jump for `.*` / `.+` immediately followed by `\1..\9` or ASCII literal.
                        if count == 0
                            && !self.icase
                            && max.is_none()
                            && min <= 1
                            && matches!(self.prog.get(body), Some(BrInst::Any(dotall))
                                if *dotall || memchr::memchr(b'\n', hay).is_none())
                            && matches!(self.prog.get(body + 1), Some(BrInst::Jump(j)) if *j == pc)
                        {
                            let search_start = if min == 0 {
                                Some(pos)
                            } else {
                                self.advance(hay, pos)
                            };
                            if let Some(ss) = search_start {
                                match self.prog.get(exit) {
                                    Some(&BrInst::Backref(idx, false)) => {
                                        if let Some(Some((gs, ge))) = f.caps.get(idx).copied() {
                                            let cap = &hay[gs..ge];
                                            if !cap.is_empty() {
                                                let direct_match = call == usize::MAX && matches!(self.prog.get(exit + 1), Some(BrInst::Match))
                                                    && require_end_at.is_none()
                                                    && !require_word_end
                                                    && !longest
                                                    && (self.c_locale || std::str::from_utf8(&hay[pos..]).is_ok());
                                                if direct_match {
                                                    let hit = if lazy {
                                                        memchr::memmem::find(&hay[ss..], cap)
                                                    } else {
                                                        memchr::memmem::rfind(&hay[ss..], cap)
                                                    };
                                                    if let Some(rel) = hit {
                                                        pos = ss + rel + cap.len();
                                                        pc = exit + 1;
                                                        continue;
                                                    }
                                                } else if memchr::memmem::find(&hay[ss..], cap).is_some() {
                                                    // exists: fall through to normal loop
                                                } else {
                                                    // impossible to match `\idx` anywhere ahead: prune immediately
                                                    // (fall through to choice pop)
                                                    // jump straight past RepStep block
                                                    if let Some(ch) = f.backtrack() {
                                                        call = ch.call;
                                                        pc = ch.pc;
                                                        pos = ch.pos;
                                                        continue;
                                                    } else {
                                                        if let Some(be) = best_end {
                                                            f.caps.copy_from_slice(&f.best_caps);
                                                            f.reset_start = f.best_reset_start;
                                                            return Ok(Some(be));
                                                        }
                                                        return Ok(None);
                                                    }
                                                }
                                                if direct_match {
                                                    // No match found in direct_match mode: fail immediately
                                                    if let Some(ch) = f.backtrack() {
                                                        call = ch.call;
                                                        pc = ch.pc;
                                                        pos = ch.pos;
                                                        continue;
                                                    } else {
                                                        if let Some(be) = best_end {
                                                            f.caps.copy_from_slice(&f.best_caps);
                                                            f.reset_start = f.best_reset_start;
                                                            return Ok(Some(be));
                                                        }
                                                        return Ok(None);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    Some(&BrInst::Lit(ch, false)) if ch.is_ascii() => {
                                        if memchr::memchr(ch as u8, &hay[ss..]).is_none() {
                                            if let Some(ch) = f.backtrack() {
                                                call = ch.call;
                                                pc = ch.pc;
                                                pos = ch.pos;
                                                continue;
                                            } else {
                                                if let Some(be) = best_end {
                                                    f.caps.copy_from_slice(&f.best_caps);
                                                    f.reset_start = f.best_reset_start;
                                                    return Ok(Some(be));
                                                }
                                                return Ok(None);
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        {
                            // A successful empty iteration retains its captures.
                            // Stop repeating at this position, but allow the exit.
                            let can_more = max.map_or(true, |m| count < m)
                                && !(count > min && pos == f.rep_pos[slot]);
                            let can_stop = count >= min;
                            if can_more && can_stop {
                                if lazy {
                                    f.trail.push(BrUndo::Rep(slot, count, f.rep_pos[slot]));
                                    f.reps[slot] = count + 1;
                                    f.rep_pos[slot] = pos;
                                    f.choices.push(BrChoice { call, pc: body, pos, trail_len: f.trail.len() });
                                    pc = exit;
                                } else {
                                    f.choices.push(BrChoice { call, pc: exit, pos, trail_len: f.trail.len() });
                                    f.trail.push(BrUndo::Rep(slot, count, f.rep_pos[slot]));
                                    f.reps[slot] = count + 1;
                                    f.rep_pos[slot] = pos;
                                    pc = body;
                                }
                                continue;
                            } else if can_more {
                                f.trail.push(BrUndo::Rep(slot, count, f.rep_pos[slot]));
                                f.reps[slot] = count + 1;
                                f.rep_pos[slot] = pos;
                                pc = body;
                                continue;
                            } else if can_stop {
                                pc = exit;
                                continue;
                            }
                        }
                    }
                    BrInst::GroupStart(idx) => {
                        f.trail.push(BrUndo::CapStart(idx, f.cap_starts[idx]));
                        f.cap_starts[idx] = pos;
                        pc += 1;
                        continue;
                    }
                    BrInst::GroupEnd(idx) => {
                        f.trail.push(BrUndo::Cap(idx, f.caps[idx]));
                        f.caps[idx] = Some((f.cap_starts[idx], pos));
                        pc += 1;
                        continue;
                    }
                    BrInst::Lookahead { want, body, after, otherwise } => {
                        let mut sub_fg = BrFrameGuard::take(f.caps.len(), self.num_reps);
                        let sub = sub_fg.get_mut();
                        sub.depth = f.calls.get(call).map_or(f.depth, |c| c.depth) + 1;
                        if self.num_groups > 0 {
                            sub.caps.copy_from_slice(&f.caps);
                            sub.cap_starts.copy_from_slice(&f.cap_starts);
                        }
                        let matched = self.exec_at(hay, search_start, pos, body, None, false, false, true, steps, sub)?.is_some();
                        if matched == want {
                            if want && self.num_groups > 0 {
                                for idx in 1..f.caps.len() {
                                    if sub.caps[idx] != f.caps[idx] {
                                        f.trail.push(BrUndo::Cap(idx, f.caps[idx]));
                                        f.caps[idx] = sub.caps[idx];
                                    }
                                    if sub.cap_starts[idx] != f.cap_starts[idx] {
                                        f.trail.push(BrUndo::CapStart(idx, f.cap_starts[idx]));
                                        f.cap_starts[idx] = sub.cap_starts[idx];
                                    }
                                }
                            }
                            pc = after;
                            continue;
                        } else if let Some(no) = otherwise {
                            pc = no;
                            continue;
                        }
                    }
                    BrInst::Lookbehind { want, body, after, fixed_len } => {
                        let mut sub_fg = BrFrameGuard::take(f.caps.len(), self.num_reps);
                        let sub = sub_fg.get_mut();
                        sub.depth = f.calls.get(call).map_or(f.depth, |c| c.depth) + 1;
                        let matched = if let Some(flen) = fixed_len {
                            if pos >= flen && (pos - flen == 0 || pos - flen == hay.len() || (hay[pos - flen] & 0xC0) != 0x80) {
                                if self.num_groups > 0 {
                                    sub.caps.copy_from_slice(&f.caps);
                                    sub.cap_starts.copy_from_slice(&f.cap_starts);
                                }
                                self.exec_at(hay, search_start, pos - flen, body, Some(pos), false, false, true, steps, sub)?.is_some()
                            } else {
                                false
                            }
                        } else {
                            let mut hit = false;
                            let mut cand = pos;
                            loop {
                                if cand == 0 || cand == hay.len() || (hay[cand] & 0xC0) != 0x80 {
                                    if self.num_groups > 0 {
                                        sub.caps.copy_from_slice(&f.caps);
                                        sub.cap_starts.copy_from_slice(&f.cap_starts);
                                    }
                                    if self.exec_at(hay, search_start, cand, body, Some(pos), false, false, true, steps, sub)?.is_some() {
                                        hit = true;
                                        break;
                                    }
                                }
                                if cand == 0 {
                                    break;
                                }
                                cand -= 1;
                            }
                            hit
                        };
                        if matched == want {
                            if want && self.num_groups > 0 {
                                for idx in 1..f.caps.len() {
                                    if sub.caps[idx] != f.caps[idx] {
                                        f.trail.push(BrUndo::Cap(idx, f.caps[idx]));
                                        f.caps[idx] = sub.caps[idx];
                                    }
                                    if sub.cap_starts[idx] != f.cap_starts[idx] {
                                        f.trail.push(BrUndo::CapStart(idx, f.cap_starts[idx]));
                                        f.cap_starts[idx] = sub.cap_starts[idx];
                                    }
                                }
                            }
                            pc = after;
                            continue;
                        }
                    }
                    BrInst::AnchorStart(multiline) => {
                        if pos == 0 || (multiline && hay[pos - 1] == b'\n') {
                            pc += 1;
                            continue;
                        }
                    }
                    BrInst::AnchorEnd(multiline) => {
                        if pos == hay.len() || (multiline && hay[pos] == b'\n') {
                            pc += 1;
                            continue;
                        }
                    }
                    BrInst::SearchStart => {
                        if pos == search_start {
                            pc += 1;
                            continue;
                        }
                    }
                    BrInst::FinalEnd => {
                        if pos == hay.len() || &hay[pos..] == b"\n" {
                            pc += 1;
                            continue;
                        }
                    }
                    BrInst::BufferStart | BrInst::BufferEnd => {
                        let boundary = if matches!(self.prog[pc], BrInst::BufferStart) { 0 } else { hay.len() };
                        if pos == boundary {
                            pc += 1;
                            continue;
                        }
                    }
                    BrInst::WordBound(_) | BrInst::WordStart | BrInst::WordEnd => {
                        let ascii = self.pcre || self.c_locale;
                        let prev = prev_is_word(hay, pos, ascii, self.raw_boundary);
                        let cur = cur_is_word(hay, pos, ascii, self.raw_boundary);
                        let matched = match self.prog[pc] {
                            BrInst::WordBound(want) => (prev != cur) == want,
                            BrInst::WordStart => !prev && cur,
                            _ => prev && !cur,
                        };
                        if matched {
                            pc += 1;
                            continue;
                        }
                    }
                    BrInst::ResetStart => {
                        f.trail.push(BrUndo::ResetStart(f.reset_start));
                        f.reset_start = Some(pos);
                        pc += 1;
                        continue;
                    }
                    BrInst::Any(dotall) => {
                        // Searching can advance over an invalid byte. A dot
                        // in a UTF-8 expression cannot consume that byte.
                        if let Some(next) = self.advance(hay, pos).filter(|&next| {
                            (dotall || hay[pos] != b'\n')
                                && (self.c_locale || hay[pos].is_ascii() || next > pos + 1)
                        }) {
                            pos = next;
                            pc += 1;
                            continue;
                        }
                    }
                    BrInst::Lit(target, icase) => {
                        if let Some((ch, adv)) = next_unit(hay, pos) {
                            if !(self.raw_boundary && adv == 1 && !ch.is_ascii())
                                && chars_eq(ch, target, icase && (!self.c_locale || (ch.is_ascii() && target.is_ascii())))
                            {
                                pos += adv;
                                pc += 1;
                                continue;
                            }
                        }
                    }
                    BrInst::RawByte(b) => {
                        if pos < hay.len() && hay[pos] == b {
                            pos += 1;
                            pc += 1;
                            continue;
                        }
                    }
                    BrInst::Class(cid) => {
                        if pos < hay.len() {
                            let b0 = hay[pos];
                            let cls = &self.classes[cid];
                            if b0 < 0x80 {
                                if cls.matches_ascii(b0) {
                                    pos += 1;
                                    pc += 1;
                                    continue;
                                }
                            } else {
                                let raw_hit = cls.has_raw() && cls.matches_raw_byte(b0);
                                if raw_hit && !cls.neg {
                                    pos += 1;
                                    pc += 1;
                                    continue;
                                }
                                if !(raw_hit && cls.neg) {
                                    if let Some((ch, adv)) = next_unit(hay, pos) {
                                        let mut hit = cls.ranges.iter().any(|&(lo, hi)| {
                                            if cls.icase {
                                                let cl = ch.to_ascii_lowercase();
                                                let lol = lo.to_ascii_lowercase();
                                                let hil = hi.to_ascii_lowercase();
                                                (cl >= lol && cl <= hil) || (ch >= lo && ch <= hi)
                                            } else {
                                                ch >= lo && ch <= hi
                                            }
                                        });
                                        if !hit {
                                            hit = cls.classes.iter().any(|class| {
                                                if self.c_locale {
                                                    matches!(class, PosixCls::Property(..)) && class.matches(b0 as char)
                                                } else {
                                                    class.matches(ch)
                                                }
                                            });
                                        }
                                        if (self.c_locale || adv > 1) && hit != cls.neg {
                                            pos += if self.c_locale { 1 } else { adv };
                                            pc += 1;
                                            continue;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    BrInst::Backref(_, icase) | BrInst::NamedRef(_, icase) => {
                        let value = match &self.prog[pc] {
                            BrInst::Backref(idx, _) => f.caps[*idx],
                            BrInst::NamedRef(ids, _) => ids.iter().find_map(|&id| f.caps[id]),
                            _ => unreachable!(),
                        };
                        if let Some((gs, ge)) = value {
                            let slice = &hay[gs..ge];
                            if pos + slice.len() <= hay.len()
                                && bytes_eq_icase(&hay[pos..pos + slice.len()], slice, icase, self.c_locale)
                            {
                                pos += slice.len();
                                pc += 1;
                                continue;
                            }
                        }
                    }
                }
            }
            if let Some(ch) = f.backtrack() {
                call = ch.call;
                pc = ch.pc;
                pos = ch.pos;
            } else {
                if let Some(be) = best_end {
                    f.caps.copy_from_slice(&f.best_caps);
                    f.reset_start = f.best_reset_start;
                    return Ok(Some(be));
                }
                return Ok(None);
            }
        }
    }
}

// ===================================================================== sed AST & parser

enum Addr {
    Line(usize),
    Last,
    Step(usize, usize), // first~step
    Regex(Option<SedRegex>), // None = // (reuse last regex)
}

struct AddrSpec {
    start: Option<Addr>,
    end: Option<AddrEnd>,
    negate: bool,
    in_range: bool,
    start_line: usize,
}

enum AddrEnd {
    Addr(Addr),
    RelLines(usize),   // +N
    MultStep(usize),   // ~N
}

enum SubstRepl {
    Lit(Vec<u8>),
    Group(usize), // 0 = &, 1..9 = \1..\9
    Case(char, bool),   // u, U, l, L, E
}

struct SubstCmd {
    re: Option<SedRegex>, // None = reuse last regex
    repl: Vec<SubstRepl>,
    simple_repl: Option<Vec<u8>>, // fast path when no groups/case transforms
    global: bool,
    nth: usize, // 0 = default (1st unless global), >=1 = specific occurrence
    print: bool,
    print_before_exec: bool,
    exec: bool,
    wfile: Option<String>,
}

struct TransMap {
    byte_lut: Option<[u8; 256]>,
    pairs: Vec<(char, char)>,
}

impl TransMap {
    fn new(pairs: Vec<(char, char)>, byte_mode: bool) -> Self {
        let byte_lut = if byte_mode || pairs.iter().all(|(f, t)| (*f as u32) < 0x80 && (*t as u32) < 0x80) {
            let mut lut = [0u8; 256];
            for (i, slot) in lut.iter_mut().enumerate() {
                *slot = i as u8;
            }
            // The first mapping wins for duplicate source characters.
            for &(f, t) in pairs.iter().rev() {
                lut[f as usize] = t as u8;
            }
            Some(lut)
        } else {
            None
        };
        Self { byte_lut, pairs }
    }
}

enum Action {
    Subst(SubstCmd),
    Delete,
    DeleteFirst,
    Print,
    PrintFirst,
    Append(Option<Vec<u8>>),
    Insert(Option<Vec<u8>>),
    Change(Option<Vec<u8>>),
    Quit(i32, bool /* print_pattern */),
    LineNum,
    Filename,
    Trans(TransMap),
    Next,
    NextAppend,
    HoldCopy,
    HoldAppend,
    GetCopy,
    GetAppend,
    Exchange,
    Branch(Option<String>),
    BranchIf(Option<String>, bool /* on_subst */),
    Label(String),
    WriteFile(String),
    WriteFirst(String),
    ReadFile(String, bool /* before the first line */),
    ReadLine(String),
    Exec(Option<String>),
    List(Option<usize>),
    Zap,
    Block(Vec<Cmd>),
    Nop,
}

struct Cmd {
    addr: AddrSpec,
    action: Action,
}

fn reset_cmds(cmds: &mut [Cmd]) {
    for c in cmds {
        c.addr.in_range = matches!(c.addr.start, Some(Addr::Line(0)));
        c.addr.start_line = 0;
        if let Action::Block(sub) = &mut c.action {
            reset_cmds(sub);
        }
    }
}

fn has_unicode_posix_class(ere: &str) -> bool {
    const CLS: [&str; 9] = [
        "[:alpha:]", "[:alnum:]", "[:lower:]", "[:upper:]",
        "[:space:]", "[:graph:]", "[:print:]", "[:punct:]", "[:cntrl:]",
    ];
    ere.contains("[:") && CLS.iter().any(|c| ere.contains(c))
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct SedSyntax {
    // Character offset of the first -e/-f after -E, also part of the cache key.
    ere_from: usize,
    c_locale: bool,
    posix: bool,
    sep: u8,
}

fn enable_ere(ere_from: &mut usize, scripts: &[String]) {
    if *ere_from == usize::MAX {
        // parse_cmds sees a single script with a newline between pieces, even
        // when a block or a branch spans a change of dialect.
        *ere_from = scripts.iter().map(|s| s.chars().count() + 1).sum();
    }
}

fn compile_sed_regex(pat: &str, syntax: SedSyntax, pos: usize, icase: bool, multiline: bool) -> Result<SedRegex, String> {
    let SedSyntax { ere_from, c_locale, posix, sep } = syntax;
    let ere = pos >= ere_from;
    let line_sep = multiline.then_some(sep);
    let wrap = |re| if line_sep == Some(0) { SedRegex::NulLines(Arc::new(re)) } else { re };
    if pat.is_empty() {
        return Err("empty".into());
    }
    let expanded = unescape_sed_regex(pat, posix && !ere);
    let e = if ere { expanded } else { checked_bre_to_ere(&expanded)? };
    let features = regex_features(&e);
    let wide_empty = !c_locale && (icase || features.multibyte);
    let fallback = || {
        let mut br = BrParser::parse(&e, icase, line_sep, false, c_locale)?;
        br.raw_boundary = features.word_boundary && !c_locale;
        Ok::<_, String>(br)
    };
    if features.backref {
        let br = fallback().map_err(|err| format!("invalid regex '{}': {}", pat, err))?;
        return Ok(wrap(SedRegex::Backref(Arc::new(br), wide_empty)));
    }
    let translate = |s: &str| crate::applets::grep::rewrite_raw_tunnel_in_regex(&translate_ere(s, true, multiline));
    let r = translate(&e);
    let posix_alts = if e.contains('|') {
        crate::applets::grep::expand_posix_alts_caps(&e, 16).and_then(|(total_caps, alts)| {
            let mut v = Vec::with_capacity(alts.len());
            for (a, map) in alts {
                let ar = translate(&a);
                let fr = FastRegex::new_with_alts(ar, icase, line_sep, None, c_locale, wide_empty).ok()?;
                if fr.utf8.captures_len() != map.len() {
                    return None;
                }
                v.push((fr, map));
            }
            Some((total_caps, v))
        })
    } else {
        None
    };
    let fast = FastRegex::new_with_alts(r, icase, line_sep, posix_alts, c_locale, wide_empty)
        .map_err(|err| format!("invalid regex '{}': {}", pat, err))?;
    let unicode_classes = has_unicode_posix_class(&e);
    if !c_locale && (unicode_classes || features.word_boundary) {
        if let Ok(br) = fallback() {
            return Ok(wrap(SedRegex::Locale {
                fast: Arc::new(fast), fallback: Arc::new(br), unicode_classes,
            }));
        }
    }
    Ok(wrap(SedRegex::Fast(Arc::new(fast))))
}

/// Decode a GNU sed character escape starting at `chars[i]` (the character immediately after `\`).
/// On match, advances `*i` past the escape and returns the decoded byte.
fn decode_sed_char_escape(chars: &[char], i: &mut usize) -> Option<u8> {
    let esc = *chars.get(*i)?;
    match esc {
        'a' => { *i += 1; Some(0x07) }
        'f' => { *i += 1; Some(0x0c) }
        'n' => { *i += 1; Some(b'\n') }
        'r' => { *i += 1; Some(b'\r') }
        't' => { *i += 1; Some(b'\t') }
        'v' => { *i += 1; Some(0x0b) }
        'x' => {
            *i += 1;
            let mut val = 0u32;
            let mut digits = 0usize;
            while digits < 2 && *i < chars.len() {
                if let Some(d) = chars[*i].to_digit(16) {
                    val = (val << 4) | d;
                    *i += 1;
                    digits += 1;
                } else {
                    break;
                }
            }
            Some(if digits > 0 { val as u8 } else { b'x' })
        }
        'o' => {
            *i += 1;
            let mut val = 0u32;
            let mut digits = 0usize;
            while digits < 3 && *i < chars.len() {
                if let Some(d) = chars[*i].to_digit(8) {
                    val = (val << 3) | d;
                    *i += 1;
                    digits += 1;
                } else {
                    break;
                }
            }
            Some(if digits > 0 { (val & 0xff) as u8 } else { b'o' })
        }
        'd' => {
            *i += 1;
            let mut val = 0u32;
            let mut digits = 0usize;
            while digits < 3 && *i < chars.len() {
                if let Some(d) = chars[*i].to_digit(10) {
                    val = val * 10 + d;
                    *i += 1;
                    digits += 1;
                } else {
                    break;
                }
            }
            Some(if digits > 0 { (val & 0xff) as u8 } else { b'd' })
        }
        'c' => {
            *i += 1;
            if let Some(&ch) = chars.get(*i) {
                *i += 1;
                Some((ch as u32 as u8).to_ascii_uppercase() ^ 0x40)
            } else {
                Some(b'c')
            }
        }
        _ => None,
    }
}

fn unescape_sed_regex(s: &str, posix_bre: bool) -> String {
    let mut out = String::with_capacity(s.len());
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut bracket = false;
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() {
            if chars[i + 1] == '\\' {
                out.push('\\');
                out.push('\\');
                i += 2;
                continue;
            }
            // The BRE translator already escapes unadorned +, ? and |.
            // Decode GNU sed character escapes before the ERE is compiled.
            if !bracket && (matches!(chars[i + 1], 'D' | 'A' | 'z')
                || (posix_bre && matches!(chars[i + 1], '+' | '?' | '|')))
            {
                out.push(chars[i + 1]);
                i += 2;
                continue;
            }
            let mut j = i + 1;
            if let Some(b) = decode_sed_char_escape(&chars, &mut j) {
                if b == b'\\' {
                    out.push('\\');
                    out.push('\\');
                } else if b >= 0x80 {
                    // Tunnel raw non-ASCII bytes through PUA so `rewrite_raw_tunnel_in_regex`
                    // turns them into exact `(?-u:\xHH)` byte matches.
                    out.push(char::from_u32(crate::shell::RAW_BYTE_BASE + b as u32).unwrap());
                } else {
                    out.push(b as char);
                }
                i = j;
                continue;
            }
            out.push('\\');
            out.push(chars[i + 1]);
            i += 2;
            continue;
        }
        match chars[i] {
            '[' => bracket = true,
            ']' => bracket = false,
            _ => {}
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn parse_delimited_plain(chars: &[char], pos: &mut usize, delim: char) -> Result<String, String> {
    let mut out = String::new();
    while *pos < chars.len() {
        let c = chars[*pos];
        if c == delim {
            *pos += 1;
            return Ok(out);
        }
        if c == '\\' && *pos + 1 < chars.len() {
            let nxt = chars[*pos + 1];
            if nxt == delim {
                out.push(delim);
            } else {
                out.push('\\');
                out.push(nxt);
            }
            *pos += 2;
            continue;
        }
        out.push(c);
        *pos += 1;
    }
    Err(format!("unterminated delimiter '{}'", delim))
}

fn parse_delimited(chars: &[char], pos: &mut usize, delim: char) -> Result<String, String> {
    let mut out = String::new();
    let mut in_bracket = false;
    while *pos < chars.len() {
        let c = chars[*pos];
        if !in_bracket && c == delim {
            *pos += 1;
            return Ok(out);
        }
        if c == '\\' && *pos + 1 < chars.len() {
            let nxt = chars[*pos + 1];
            if in_bracket {
                // Inside `[...]`, GNU sed does not escape `]` or the delimiter with `\`;
                // only pair `\\` so `[a\\]` closes cleanly at `]` and `[\\t]` stays literal.
                if nxt == ']' {
                    out.push('\\');
                    *pos += 1;
                    continue;
                }
                out.push('\\');
                out.push(nxt);
                *pos += 2;
                continue;
            }
            if nxt == delim {
                out.push(delim);
            } else {
                out.push('\\');
                out.push(nxt);
            }
            *pos += 2;
            continue;
        }
        if c == '[' && !in_bracket {
            in_bracket = true;
            out.push(c);
            *pos += 1;
            if *pos < chars.len() && chars[*pos] == '^' {
                out.push(chars[*pos]);
                *pos += 1;
            }
            if *pos < chars.len() && chars[*pos] == ']' {
                out.push(']');
                *pos += 1;
            }
            continue;
        }
        if in_bracket {
            if c == '[' && *pos + 1 < chars.len() && matches!(chars[*pos + 1], ':' | '.' | '=') {
                let kind = chars[*pos + 1];
                out.push('[');
                out.push(kind);
                *pos += 2;
                while *pos < chars.len() {
                    let cc = chars[*pos];
                    out.push(cc);
                    *pos += 1;
                    if cc == kind && *pos < chars.len() && chars[*pos] == ']' {
                        out.push(']');
                        *pos += 1;
                        break;
                    }
                }
                continue;
            }
            if c == ']' {
                in_bracket = false;
            }
        }
        out.push(c);
        *pos += 1;
    }
    Err(format!("unterminated delimiter '{}'", delim))
}

// Locate the boundary before decoding numeric and control escapes. Only
// a backslash immediately preceding a delimiter can quote it.
fn sed_arg_end(chars: &[char], mut i: usize, delim: char) -> usize {
    while i < chars.len() && chars[i] != delim {
        if chars[i] == '\\' && i + 1 < chars.len() {
            i += 1;
            if delim == '\n' && chars[i..].starts_with(&['\r', '\n']) {
                i += 1;
            }
        } else if delim == '\n' && chars[i..].starts_with(&['\r', '\n']) {
            break;
        }
        i += 1;
    }
    i
}

// Within a bounded argument, \c may take a quoted delimiter or a
// quoted backslash as its operand, but cannot recursively decode an escape.
fn decode_arg_escape(chars: &[char], i: &mut usize, delim: Option<char>) -> Result<Option<u8>, String> {
    if chars[*i..].starts_with(&['c', '\\']) {
        let next = chars.get(*i + 2).copied();
        if next != Some('\\') && (delim.is_none() || next != delim) {
            return Err(r"recursive escaping after \c not allowed".into());
        }
        *i += 3;
        return Ok(Some((next.unwrap() as u8).to_ascii_uppercase() ^ 0x40));
    }
    Ok(decode_sed_char_escape(chars, i))
}

fn parse_repl(chars: &[char], pos: &mut usize, delim: char, posix: bool, c_locale: bool) -> Result<(Vec<SubstRepl>, Option<Vec<u8>>), String> {
    let end = sed_arg_end(chars, *pos, delim);
    let mut parts: Vec<SubstRepl> = Vec::new();
    let mut cur: Vec<u8> = Vec::new();
    let mut simple = true;
    let mut cbuf = [0u8; 4];
    while *pos < chars.len() {
        let c = chars[*pos];
        if *pos == end {
            *pos += 1;
            if !cur.is_empty() {
                parts.push(SubstRepl::Lit(cur));
            }
            let simple_repl = if simple {
                let mut v = Vec::new();
                for p in &parts {
                    if let SubstRepl::Lit(l) = p {
                        v.extend_from_slice(l);
                    }
                }
                Some(v)
            } else {
                None
            };
            return Ok((parts, simple_repl));
        }
        if c == '&' {
            if !cur.is_empty() {
                parts.push(SubstRepl::Lit(std::mem::take(&mut cur)));
            }
            parts.push(SubstRepl::Group(0));
            simple = false;
            *pos += 1;
            continue;
        }
        if c == '\\' && *pos + 1 < chars.len() {
            let n = chars[*pos + 1];
            match n {
                '0'..='9' => {
                    *pos += 2;
                    if !cur.is_empty() {
                        parts.push(SubstRepl::Lit(std::mem::take(&mut cur)));
                    }
                    parts.push(SubstRepl::Group((n as u8 - b'0') as usize));
                    simple = false;
                }
                'u' | 'U' | 'l' | 'L' | 'E' if !posix => {
                    *pos += 2;
                    if !cur.is_empty() {
                        parts.push(SubstRepl::Lit(std::mem::take(&mut cur)));
                    }
                    parts.push(SubstRepl::Case(n, c_locale));
                    simple = false;
                }
                _ => {
                    let mut j = *pos + 1;
                    if n == 'c' && j + 1 == end {
                        cur.push(b'\\');
                        *pos = end;
                    } else if let Some(b) = decode_arg_escape(&chars[..end], &mut j, Some(delim))? {
                        cur.push(b);
                        *pos = j;
                    } else if n == crate::shell::RAW_BYTE_ESC
                        && *pos + 2 < chars.len()
                        && (0x10FF7F..=0x10FFFF).contains(&(chars[*pos + 2] as u32))
                    {
                        cur.extend_from_slice(chars[*pos + 2].encode_utf8(&mut cbuf).as_bytes());
                        *pos += 3;
                    } else if (0x10FF80..=0x10FFFF).contains(&(n as u32)) {
                        cur.push((n as u32 - crate::shell::RAW_BYTE_BASE) as u8);
                        *pos += 2;
                    } else {
                        *pos += 2;
                        cur.extend_from_slice(n.encode_utf8(&mut cbuf).as_bytes());
                    }
                }
            }
            continue;
        }
        if c == crate::shell::RAW_BYTE_ESC
            && *pos + 1 < chars.len()
            && (0x10FF7F..=0x10FFFF).contains(&(chars[*pos + 1] as u32))
        {
            cur.extend_from_slice(chars[*pos + 1].encode_utf8(&mut cbuf).as_bytes());
            *pos += 2;
        } else if (0x10FF80..=0x10FFFF).contains(&(c as u32)) {
            cur.push((c as u32 - crate::shell::RAW_BYTE_BASE) as u8);
            *pos += 1;
        } else {
            cur.extend_from_slice(c.encode_utf8(&mut cbuf).as_bytes());
            *pos += 1;
        }
    }
    Err("unterminated `s' command".into())
}

fn parse_addr(chars: &[char], pos: &mut usize, syntax: SedSyntax) -> Result<Option<Addr>, String> {
    let posix = syntax.posix;
    skip_spaces(chars, pos);
    if *pos >= chars.len() {
        return Ok(None);
    }
    let c = chars[*pos];
    if c == '$' {
        *pos += 1;
        return Ok(Some(Addr::Last));
    }
    if c.is_ascii_digit() {
        let start = *pos;
        while *pos < chars.len() && chars[*pos].is_ascii_digit() {
            *pos += 1;
        }
        let n: usize = chars[start..*pos].iter().collect::<String>().parse().unwrap_or(0);
        if posix && n == 0 {
            return Err("invalid usage of line address 0".into());
        }
        if !posix && *pos < chars.len() && chars[*pos] == '~' {
            *pos += 1;
            let s2 = *pos;
            while *pos < chars.len() && chars[*pos].is_ascii_digit() {
                *pos += 1;
            }
            let step: usize = chars[s2..*pos].iter().collect::<String>().parse().unwrap_or(0);
            return Ok(Some(if step == 0 { Addr::Line(n) } else { Addr::Step(n, step) }));
        }
        return Ok(Some(Addr::Line(n)));
    }
    if c == '/' || (c == '\\' && *pos + 1 < chars.len()) {
        let delim = if c == '\\' {
            *pos += 1;
            let d = chars[*pos];
            *pos += 1;
            d
        } else {
            *pos += 1;
            '/'
        };
        if !delim.is_ascii() {
            return Err("delimiter character is not a single-byte character".into());
        }
        let pat = parse_delimited(chars, pos, delim)?;
        let mut icase = false;
        let mut multiline = false;
        // GNU sed regex address flags are uppercase I and M only (lowercase i is the insert command).
        while *pos < chars.len() {
            match chars[*pos] {
                'I' if !posix => { icase = true; *pos += 1; }
                'M' if !posix => { multiline = true; *pos += 1; }
                _ => break,
            }
        }
        let re = if pat.is_empty() {
            if icase || multiline {
                return Err("cannot specify modifiers on empty regexp".into());
            }
            None
        } else {
            Some(compile_sed_regex(&pat, syntax, *pos, icase, multiline)?)
        };
        return Ok(Some(Addr::Regex(re)));
    }
    Ok(None)
}

fn skip_spaces(chars: &[char], pos: &mut usize) {
    while *pos < chars.len() && matches!(chars[*pos], ' ' | '\t') {
        *pos += 1;
    }
}

fn skip_sep(chars: &[char], pos: &mut usize) {
    while *pos < chars.len() && matches!(chars[*pos], ' ' | '\t' | ';' | '\n' | '\r') {
        *pos += 1;
    }
}

fn read_text_arg(chars: &[char], pos: &mut usize) -> Result<Option<Vec<u8>>, String> {
    skip_spaces(chars, pos);
    if matches!(chars.get(*pos), None | Some('\n' | '\r')) {
        return Err("expected \\ after 'a', 'c' or 'i'".into());
    }
    let mut had_bs = false;
    let mut had_nl_after_bs = false;
    if *pos < chars.len() && chars[*pos] == '\\' {
        had_bs = true;
        *pos += 1;
        if *pos < chars.len() && chars[*pos] == '\r' {
            *pos += 1;
        }
        if *pos < chars.len() && chars[*pos] == '\n' {
            had_nl_after_bs = true;
            *pos += 1;
        }
    }
    if *pos >= chars.len() && had_bs && !had_nl_after_bs {
        return Ok(None);
    }
    let end = sed_arg_end(chars, *pos, '\n');
    let mut out: Vec<u8> = Vec::new();
    let mut cbuf = [0u8; 4];
    while *pos < end {
        let c = chars[*pos];
        if c == '\\' {
            if *pos + 1 >= chars.len() {
                *pos += 1;
                break;
            }
            let n = chars[*pos + 1];
            if n == '\n' {
                out.push(b'\n');
                *pos += 2;
                continue;
            }
            if n == '\r' && *pos + 2 < chars.len() && chars[*pos + 2] == '\n' {
                out.push(b'\n');
                *pos += 3;
                continue;
            }
            let mut j = *pos + 1;
            if n == 'c' && j + 1 == end {
                *pos = end;
                break;
            }
            if let Some(b) = decode_arg_escape(&chars[..end], &mut j, None)? {
                out.push(b);
                *pos = j;
                continue;
            }
            if n == crate::shell::RAW_BYTE_ESC
                && *pos + 2 < chars.len()
                && (0x10FF7F..=0x10FFFF).contains(&(chars[*pos + 2] as u32))
            {
                out.extend_from_slice(chars[*pos + 2].encode_utf8(&mut cbuf).as_bytes());
                *pos += 3;
                continue;
            }
            if (0x10FF80..=0x10FFFF).contains(&(n as u32)) {
                out.push((n as u32 - crate::shell::RAW_BYTE_BASE) as u8);
                *pos += 2;
                continue;
            }
            out.extend_from_slice(n.encode_utf8(&mut cbuf).as_bytes());
            *pos += 2;
            continue;
        }
        if c == crate::shell::RAW_BYTE_ESC
            && *pos + 1 < chars.len()
            && (0x10FF7F..=0x10FFFF).contains(&(chars[*pos + 1] as u32))
        {
            out.extend_from_slice(chars[*pos + 1].encode_utf8(&mut cbuf).as_bytes());
            *pos += 2;
        } else if (0x10FF80..=0x10FFFF).contains(&(c as u32)) {
            out.push((c as u32 - crate::shell::RAW_BYTE_BASE) as u8);
            *pos += 1;
        } else {
            out.extend_from_slice(c.encode_utf8(&mut cbuf).as_bytes());
            *pos += 1;
        }
    }
    if end < chars.len() {
        *pos = end + if chars[end] == '\r' { 2 } else { 1 };
    }
    Ok(Some(out))
}

fn read_word_arg(chars: &[char], pos: &mut usize) -> String {
    skip_spaces(chars, pos);
    let mut s = String::new();
    while *pos < chars.len() && !matches!(chars[*pos], '\n' | '\r' | ';' | '}') {
        s.push(chars[*pos]);
        *pos += 1;
    }
    s.trim_end().to_string()
}

fn read_filename_arg(chars: &[char], pos: &mut usize) -> Result<String, String> {
    skip_spaces(chars, pos);
    let mut s = String::new();
    while *pos < chars.len() && !matches!(chars[*pos], '\n' | '\r') {
        s.push(chars[*pos]);
        *pos += 1;
    }
    if s.is_empty() { Err("missing filename".into()) } else { Ok(s) }
}

fn read_exec_arg(chars: &[char], pos: &mut usize) -> Option<String> {
    skip_spaces(chars, pos);
    if *pos >= chars.len() || matches!(chars[*pos], '\n' | '\r' | ';' | '}') {
        return None;
    }
    let mut s = String::new();
    while *pos < chars.len() {
        let c = chars[*pos];
        if c == '\n' {
            *pos += 1;
            break;
        }
        if c == '\r' && *pos + 1 < chars.len() && chars[*pos + 1] == '\n' {
            *pos += 2;
            break;
        }
        if c == '\\' && *pos + 1 < chars.len() {
            if chars[*pos + 1] == '\n' {
                s.push('\n');
                *pos += 2;
                continue;
            }
            if chars[*pos + 1] == '\r' && *pos + 2 < chars.len() && chars[*pos + 2] == '\n' {
                s.push('\n');
                *pos += 3;
                continue;
            }
        }
        s.push(c);
        *pos += 1;
    }
    let t = s.trim_end().to_string();
    if t.is_empty() { None } else { Some(t) }
}

fn parse_cmds(chars: &[char], pos: &mut usize, syntax: SedSyntax, in_block: bool, depth: usize) -> Result<Vec<Cmd>, String> {
    let SedSyntax { c_locale, posix, .. } = syntax;
    if depth >= 128 {
        return Err("too many nested `{' blocks".into());
    }
    let mut cmds = Vec::new();
    loop {
        skip_sep(chars, pos);
        if *pos >= chars.len() {
            if in_block {
                return Err("unmatched `{'".into());
            }
            break;
        }
        if chars[*pos] == '#' {
            while *pos < chars.len() && chars[*pos] != '\n' {
                *pos += 1;
            }
            continue;
        }
        if chars[*pos] == '}' {
            if in_block {
                *pos += 1;
                break;
            } else {
                return Err("unexpected `}'".into());
            }
        }
        let mut start = parse_addr(chars, pos, syntax)?;
        skip_spaces(chars, pos);
        let end = if start.is_some() && *pos < chars.len() && chars[*pos] == ',' {
            *pos += 1;
            skip_spaces(chars, pos);
            if posix && matches!(chars.get(*pos), Some('+' | '~')) {
                return Err("unexpected ','".into());
            }
            if *pos < chars.len() && chars[*pos] == '+' {
                *pos += 1;
                let s = *pos;
                while *pos < chars.len() && chars[*pos].is_ascii_digit() {
                    *pos += 1;
                }
                let n: usize = chars[s..*pos].iter().collect::<String>().parse().unwrap_or(0);
                Some(AddrEnd::RelLines(n))
            } else if *pos < chars.len() && chars[*pos] == '~' {
                *pos += 1;
                let s = *pos;
                while *pos < chars.len() && chars[*pos].is_ascii_digit() {
                    *pos += 1;
                }
                let n: usize = chars[s..*pos].iter().collect::<String>().parse().unwrap_or(0);
                Some(AddrEnd::MultStep(n))
            } else {
                Some(AddrEnd::Addr(parse_addr(chars, pos, syntax)?.ok_or("missing second address")?))
            }
        } else {
            None
        };
        skip_spaces(chars, pos);
        let mut negate = false;
        if *pos < chars.len() && chars[*pos] == '!' {
            negate = true;
            *pos += 1;
            skip_spaces(chars, pos);
            if *pos < chars.len() && chars[*pos] == '!' {
                return Err("multiple `!'s".into());
            }
        }
        if *pos >= chars.len() {
            return Err("missing command".into());
        }
        // GNU's 0,/re/ is already active before line one. Once closed it
        // cannot reopen: no actual input line has the address zero.
        let prepend = matches!(start, Some(Addr::Line(0))) && end.is_none() && chars[*pos] == 'r';
        if prepend {
            start = Some(Addr::Line(1));
        }
        let in_range = matches!(start, Some(Addr::Line(0)));
        if in_range && !matches!(end, Some(AddrEnd::Addr(Addr::Regex(_)))) {
            return Err("invalid usage of line address 0".into());
        }
        let cmd_ch = chars[*pos];
        *pos += 1;
        if posix && matches!(cmd_ch, 'T' | 'Q' | 'F' | 'R' | 'W' | 'e' | 'z' | 'v') {
            return Err(format!("unknown command: '{}'", cmd_ch));
        }
        let action = match cmd_ch {
            '{' => Action::Block(parse_cmds(chars, pos, syntax, true, depth + 1)?),
            'd' => Action::Delete,
            'D' => Action::DeleteFirst,
            'p' => Action::Print,
            'P' => Action::PrintFirst,
            'n' => Action::Next,
            'N' => Action::NextAppend,
            'h' => Action::HoldCopy,
            'H' => Action::HoldAppend,
            'g' => Action::GetCopy,
            'G' => Action::GetAppend,
            'x' => Action::Exchange,
            '=' => Action::LineNum,
            'F' => Action::Filename,
            'l' => {
                while *pos < chars.len() && matches!(chars[*pos], ' ' | '\t') {
                    *pos += 1;
                }
                let start_num = *pos;
                while *pos < chars.len() && chars[*pos].is_ascii_digit() {
                    *pos += 1;
                }
                let width = if *pos > start_num {
                    chars[start_num..*pos].iter().collect::<String>().parse::<usize>().ok()
                } else {
                    None
                };
                Action::List(width)
            }
            'z' => Action::Zap,
            'v' => {
                let ver = read_word_arg(chars, pos);
                if !ver.is_empty() {
                    let cur: [u64; 3] = [4, 9, 0];
                    let mut parts = [0u64; 3];
                    for (idx, p) in ver.split('.').take(3).enumerate() {
                        let digits: String = p.chars().take_while(|c| c.is_ascii_digit()).collect();
                        if !digits.is_empty() {
                            parts[idx] = digits.parse::<u64>().unwrap_or(u64::MAX);
                        }
                    }
                    if parts > cur {
                        return Err(format!("expected newer version of sed ({})", ver));
                    }
                }
                Action::Nop
            }
            'q' | 'Q' => {
                if end.is_some() {
                    return Err("command only uses one address".into());
                }
                skip_spaces(chars, pos);
                let begin = *pos;
                while *pos < chars.len() && chars[*pos].is_ascii_digit() {
                    *pos += 1;
                }
                let code = if *pos == begin { 0 } else {
                    chars[begin..*pos].iter().collect::<String>().parse::<i32>().map_err(|_| "invalid exit status")?
                };
                Action::Quit(code & 0xff, cmd_ch == 'q')
            }
            'a' => Action::Append(read_text_arg(chars, pos)?),
            'i' => Action::Insert(read_text_arg(chars, pos)?),
            'c' => Action::Change(read_text_arg(chars, pos)?),
            ':' => {
                let label = read_word_arg(chars, pos);
                if label.is_empty() || start.is_some() {
                    return Err("invalid label".into());
                }
                Action::Label(label)
            }
            'b' => {
                let l = read_word_arg(chars, pos);
                Action::Branch(if l.is_empty() { None } else { Some(l) })
            }
            't' | 'T' => {
                let l = read_word_arg(chars, pos);
                Action::BranchIf(if l.is_empty() { None } else { Some(l) }, cmd_ch == 't')
            }
            'w' => Action::WriteFile(read_filename_arg(chars, pos)?),
            'W' => Action::WriteFirst(read_filename_arg(chars, pos)?),
            'r' => Action::ReadFile(read_filename_arg(chars, pos)?, prepend),
            'R' => Action::ReadLine(read_filename_arg(chars, pos)?),
            'e' => Action::Exec(read_exec_arg(chars, pos)),
            'y' => {
                if *pos >= chars.len() {
                    return Err("unterminated `y' command".into());
                }
                let delim = chars[*pos];
                if !delim.is_ascii() || matches!(delim, '\n' | '\r' | '\\') {
                    return Err("delimiter character is not a single-byte character".into());
                }
                *pos += 1;
                let from = parse_delimited_plain(chars, pos, delim)?;
                let to = parse_delimited_plain(chars, pos, delim)?;
                let byte_mode = c_locale || crate::shell::has_raw_tunnel(&from) || crate::shell::has_raw_tunnel(&to);
                let units = |s: &str| {
                    let chars = unescape_y(s, byte_mode);
                    if byte_mode {
                        let decoded = chars.into_iter().collect::<String>();
                        crate::shell::decode_raw_bytes(&decoded).iter().copied().map(char::from).collect()
                    } else {
                        chars
                    }
                };
                let (fc, tc) = (units(&from), units(&to));
                if fc.len() != tc.len() {
                    return Err("transform strings are not the same length".into());
                }
                Action::Trans(TransMap::new(fc.into_iter().zip(tc).collect(), byte_mode))
            }
            's' => {
                if *pos >= chars.len() {
                    return Err("unterminated `s' command".into());
                }
                let delim = chars[*pos];
                if !delim.is_ascii() || matches!(delim, '\n' | '\r' | '\\') {
                    return Err("delimiter character is not a single-byte character".into());
                }
                *pos += 1;
                let pat = parse_delimited(chars, pos, delim)?;
                let (repl, simple_repl) = parse_repl(chars, pos, delim, posix, c_locale)?;
                let (mut global, mut print, mut exec, mut icase, mut multiline, mut nth) = (false, false, false, false, false, 0usize);
                let mut print_before_exec = false;
                let mut saw_num = false;
                let mut in_num = false;
                let mut wfile = None;
                while *pos < chars.len() && !matches!(chars[*pos], ';' | '\n' | '\r' | '}' | '#') {
                    let fc = chars[*pos];
                    *pos += 1;
                    match fc {
                        'g' => {
                            if global {
                                return Err("multiple `g' options to `s' command".into());
                            }
                            global = true;
                            in_num = false;
                        }
                        'p' => {
                            if print || print_before_exec {
                                return Err("multiple `p' options to `s' command".into());
                            }
                            print = true;
                            in_num = false;
                        }
                        'i' | 'I' if !posix => {
                            icase = true;
                            in_num = false;
                        }
                        'm' | 'M' if !posix => {
                            multiline = true;
                            in_num = false;
                        }
                        '0'..='9' => {
                            if saw_num && !in_num {
                                return Err("multiple number options to `s' command".into());
                            }
                            saw_num = true;
                            in_num = true;
                            nth = nth.saturating_mul(10).saturating_add((fc as u8 - b'0') as usize);
                        }
                        'e' if !posix => {
                            if !exec {
                                print_before_exec = print;
                                print = false;
                            }
                            exec = true;
                            in_num = false;
                        }
                        'w' => {
                            wfile = Some(read_filename_arg(chars, pos)?);
                            break;
                        }
                        ' ' | '\t' => {
                            in_num = false;
                        }
                        _ => return Err(format!("unknown option to `s': '{}'", fc)),
                    }
                }
                if saw_num && nth == 0 {
                    return Err("number option to `s' command may not be zero".into());
                }
                let re = if pat.is_empty() {
                    if icase || multiline {
                        return Err("cannot specify modifiers on empty regexp".into());
                    }
                    None
                } else {
                    let compiled = compile_sed_regex(&pat, syntax, *pos, icase, multiline)?;
                    validate_subst_backrefs(&repl, &compiled)?;
                    Some(compiled)
                };
                Action::Subst(SubstCmd { re, repl, simple_repl, global, nth, print, print_before_exec, exec, wfile })
            }
            other => return Err(format!("unknown command: `{}'", other)),
        };
        // a/i/c/e consume their terminating newline. Other commands need a
        // real separator, even when the next byte is another valid command.
        if !matches!(cmd_ch, 'a' | 'i' | 'c' | 'e') {
            skip_spaces(chars, pos);
            if *pos < chars.len() && !matches!(chars[*pos], ';' | '\n' | '\r' | '}' | '#') {
                return Err("extra characters after command".into());
            }
        }
        cmds.push(Cmd {
            addr: AddrSpec { start, end, negate, in_range, start_line: 0 },
            action,
        });
    }
    Ok(cmds)
}

fn unescape_y(s: &str, byte_mode: bool) -> Vec<char> {
    let mut out = Vec::new();
    let cs: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        if cs[i] == '\\' && i + 1 < cs.len() {
            let mut j = i + 1;
            if let Some(b) = decode_sed_char_escape(&cs, &mut j) {
                out.push(if byte_mode && b >= 128 {
                    char::from_u32(crate::shell::RAW_BYTE_BASE + b as u32).unwrap()
                } else { b as char });
                i = j;
            } else if cs[i + 1] == crate::shell::RAW_BYTE_ESC
                && i + 2 < cs.len()
                && (0x10FF7F..=0x10FFFF).contains(&(cs[i + 2] as u32))
            {
                out.push(crate::shell::RAW_BYTE_ESC);
                out.push(cs[i + 2]);
                i += 3;
            } else {
                out.push(cs[i + 1]);
                i += 2;
            }
        } else if cs[i] == crate::shell::RAW_BYTE_ESC
            && i + 1 < cs.len()
            && (0x10FF7F..=0x10FFFF).contains(&(cs[i + 1] as u32))
        {
            out.push(crate::shell::RAW_BYTE_ESC);
            out.push(cs[i + 1]);
            i += 2;
        } else {
            out.push(cs[i]);
            i += 1;
        }
    }
    out
}

// ===================================================================== execution helpers

fn addr_matches(addr: &Addr, line_no: usize, is_last: bool, pat: &[u8], last_re: &mut Option<SedRegex>) -> Result<bool, String> {
    Ok(match addr {
        Addr::Line(n) => line_no == *n,
        Addr::Last => is_last,
        Addr::Step(first, step) => {
            if *step == 0 {
                line_no == *first
            } else {
                line_no >= *first && (line_no - *first) % *step == 0
            }
        }
        Addr::Regex(Some(re)) => {
            *last_re = Some(re.clone());
            re.is_match(pat)?
        }
        Addr::Regex(None) => match last_re.as_ref() {
            Some(re) => re.is_match(pat)?,
            None => return Err("no previous regular expression".into()),
        },
    })
}

fn check_addr(spec: &mut AddrSpec, line_no: usize, is_last: bool, pat: &[u8], last_re: &mut Option<SedRegex>) -> Result<bool, String> {
    let matched = match (&spec.start, &spec.end) {
        (None, _) => true,
        (Some(st), None) => addr_matches(st, line_no, is_last, pat, last_re)?,
        (Some(st), Some(end)) => {
            if !spec.in_range {
                // A numeric start can be passed by d, n or a branch. Enter
                // once, on the first visit at or after it. Relative bounds
                // count from that visit, while numeric ends remain absolute.
                let entered = if let Addr::Line(sn) = st {
                    *sn != 0 && spec.start_line == 0 && line_no >= *sn
                        && !(line_no > *sn && matches!(end, AddrEnd::Addr(Addr::Line(en)) if line_no > *en))
                } else {
                    addr_matches(st, line_no, is_last, pat, last_re)?
                };
                if entered {
                    spec.in_range = true;
                    spec.start_line = line_no;
                    match end {
                        AddrEnd::Addr(Addr::Line(en)) if line_no >= *en => spec.in_range = false,
                        AddrEnd::Addr(Addr::Step(first, step))
                            if (*step == 0 && line_no >= *first)
                                || (*step > 0 && line_no >= *first && (line_no - *first) % *step == 0) =>
                        {
                            spec.in_range = false;
                        }
                        AddrEnd::RelLines(0) => spec.in_range = false,
                        AddrEnd::MultStep(0) => spec.in_range = false,
                        AddrEnd::Addr(Addr::Last) if is_last => spec.in_range = false,
                        _ => {}
                    }
                    true
                } else {
                    false
                }
            } else {
                match end {
                    AddrEnd::Addr(Addr::Line(en)) if line_no > *en => {
                        spec.in_range = false;
                        false
                    }
                    _ => {
                        let done = match end {
                            AddrEnd::Addr(Addr::Line(en)) => line_no >= *en,
                            AddrEnd::Addr(ea) => addr_matches(ea, line_no, is_last, pat, last_re)?,
                            AddrEnd::RelLines(n) => line_no >= spec.start_line.saturating_add(*n),
                            AddrEnd::MultStep(m) => *m == 0 || line_no >= spec.start_line.saturating_add(m - spec.start_line % m),
                        };
                        if done {
                            spec.in_range = false;
                        }
                        true
                    }
                }
            }
        }
    };
    Ok(if spec.negate { !matched } else { matched })
}

#[inline]
fn advance_after_empty(hay: &[u8], pos: usize, wide: bool) -> Option<usize> {
    if wide {
        next_unit(hay, pos).map(|(_, len)| pos + len)
    } else {
        (pos < hay.len()).then_some(pos + 1)
    }
}

#[derive(Clone, Copy, Default)]
struct CaseState {
    ascii: bool,
    next: u8,    // 0=none, 1=upper_next, 2=lower_next
    persist: u8, // 0=none, 1=upper_all, 2=lower_all
}

impl CaseState {
    #[inline]
    fn is_plain(self) -> bool {
        self.next == 0 && self.persist == 0
    }
    #[inline]
    fn apply(&mut self, c: char, ascii: bool) {
        self.ascii = ascii;
        match c {
            'u' => self.next = 1,
            'l' => self.next = 2,
            'U' => { self.persist = 1; self.next = 0; }
            'L' => { self.persist = 2; self.next = 0; }
            'E' => { self.next = 0; self.persist = 0; }
            _ => {}
        }
    }
}

/// GNU sed and awk map one wide character at a time. Rust exposes full
/// mappings, so discard expansions except where a simple mapping exists.
pub(super) fn simple_case(c: char, lower: bool) -> char {
    if lower {
        return crate::expand::simple_lower_char(c);
    }
    // Greek vowels with iota subscript have a single precomposed capital.
    match c {
        '\u{1f80}'..='\u{1f87}' | '\u{1f90}'..='\u{1f97}' | '\u{1fa0}'..='\u{1fa7}' =>
            char::from_u32(c as u32 + 8).unwrap(),
        '\u{1fb3}' => '\u{1fbc}',
        '\u{1fc3}' => '\u{1fcc}',
        '\u{1ff3}' => '\u{1ffc}',
        _ => crate::expand::simple_upper_char(c),
    }
}

fn push_styled_bytes(bytes: &[u8], state: &mut CaseState, out: &mut Vec<u8>) {
    if state.is_plain() || bytes.is_empty() {
        out.extend_from_slice(bytes);
        return;
    }
    if state.ascii || bytes.is_ascii() {
        out.reserve(bytes.len());
        let mut slice = bytes;
        if state.next != 0 {
            let (&first, rest) = slice.split_first().unwrap();
            out.push(if state.next == 1 { first.to_ascii_uppercase() } else { first.to_ascii_lowercase() });
            state.next = 0;
            slice = rest;
        }
        match state.persist {
            0 => out.extend_from_slice(slice),
            1 => out.extend(slice.iter().map(|b| b.to_ascii_uppercase())),
            2 => out.extend(slice.iter().map(|b| b.to_ascii_lowercase())),
            _ => out.extend_from_slice(slice),
        }
        return;
    }
    let mut i = 0;
    let mut cbuf = [0u8; 4];
    while i < bytes.len() {
        let b = bytes[i];
        let eff = if state.next != 0 { state.next } else { state.persist };
        if b < 0x80 {
            let c = b as char;
            match eff {
                1 => out.push(c.to_ascii_uppercase() as u8),
                2 => out.push(c.to_ascii_lowercase() as u8),
                _ => out.push(b),
            }
            state.next = 0;
            i += 1;
            continue;
        }
        let max_len = (bytes.len() - i).min(4);
        let mut decoded = None;
        for len in 2..=max_len {
            if let Ok(s) = std::str::from_utf8(&bytes[i..i + len]) {
                if let Some(ch) = s.chars().next() {
                    decoded = Some((ch, ch.len_utf8()));
                    break;
                }
            }
        }
        if let Some((c, len)) = decoded {
            let mapped = if eff == 0 { c } else { simple_case(c, eff == 2) };
            out.extend_from_slice(mapped.encode_utf8(&mut cbuf).as_bytes());
            state.next = 0;
            i += len;
        } else {
            out.push(b);
            i += 1;
        }
    }
}

fn expand_subst_repl_slices(parts: &[SubstRepl], caps: &[Option<(usize, usize)>], hay: &[u8], out: &mut Vec<u8>) {
    let mut state = CaseState::default();
    for p in parts {
        match p {
            SubstRepl::Lit(b) => push_styled_bytes(b, &mut state, out),
            SubstRepl::Group(g) => {
                if let Some(Some((gs, ge))) = caps.get(*g) {
                    push_styled_bytes(&hay[*gs..*ge], &mut state, out);
                }
            }
            SubstRepl::Case(c, ascii) => state.apply(*c, *ascii),
        }
    }
}

fn validate_subst_backrefs(repl: &[SubstRepl], re: &SedRegex) -> Result<(), String> {
    let n = re.captures_len();
    for p in repl {
        if let SubstRepl::Group(g) = p {
            if *g > 0 && *g >= n {
                let quote = if cfg!(windows) { '\'' } else { '\x60' };
                return Err(format!("invalid reference \\{g} on {quote}s' command's RHS"));
            }
        }
    }
    Ok(())
}

fn apply_subst(cmd: &SubstCmd, pat: &mut Vec<u8>, last_re: &mut Option<SedRegex>) -> Result<bool, String> {
    let re_ref = if let Some(ref r) = cmd.re {
        *last_re = Some(r.clone());
        r.for_record(pat)
    } else if let Some(ref r) = *last_re {
        validate_subst_backrefs(&cmd.repl, r)?;
        r.for_record(pat)
    } else {
        return Err("no previous regular expression".into());
    };
    let wide_empty = re_ref.wide_empty();
    let want_nth = if cmd.nth > 0 { cmd.nth } else { 1 };

    let mut search_pos = 0usize;
    let mut write_pos = 0usize;
    let mut prev_match_end = 0usize;
    let mut prev_nonempty = false;
    let mut idx = 0usize;
    let mut did = false;
    let mut out = Vec::new();

    // Fast path for `SedRegex::Fast` using reused CaptureLocations
    if let SedRegex::Fast(ref fast) = re_ref {
        if !fast.has_posix_alts() {
        let re = &fast.utf8;
        if let Some(ref lit) = cmd.simple_repl {
            let mut m = match re.find_at(pat, 0) {
                Some(m) => m,
                None => return Ok(false),
            };
            loop {
                let ms = m.start();
                let me = m.end();
                let skip_empty = ms == me && prev_nonempty && ms == prev_match_end;
                if !skip_empty {
                    idx += 1;
                    prev_nonempty = me > ms;
                    prev_match_end = me;
                    if idx == want_nth || (cmd.global && idx >= want_nth) {
                        if !did {
                            out.reserve(pat.len());
                            did = true;
                        }
                        out.extend_from_slice(&pat[write_pos..ms]);
                        out.extend_from_slice(lit);
                        write_pos = me;
                        if !cmd.global {
                            break;
                        }
                    }
                }
                let next_pos = if ms == me {
                    match advance_after_empty(pat, me, wide_empty) {
                        Some(np) => np,
                        None => break,
                    }
                } else {
                    me
                };
                if next_pos > pat.len() {
                    break;
                }
                match re.find_at(pat, next_pos) {
                    Some(nm) => m = nm,
                    None => break,
                }
            }
            if did {
                out.extend_from_slice(&pat[write_pos..]);
                *pat = out;
            }
            return Ok(did);
        }

        let mut locs = re.capture_locations();
        let mut m = match re.captures_read_at(&mut locs, pat, 0) {
            Some(m) => m,
            None => return Ok(false),
        };
        let ncaps = locs.len();
        let mut cap_vec = vec![None; ncaps];
        loop {
            let ms = m.start();
            let me = m.end();
            let skip_empty = ms == me && prev_nonempty && ms == prev_match_end;
            if !skip_empty {
                idx += 1;
                prev_nonempty = me > ms;
                prev_match_end = me;
                if idx == want_nth || (cmd.global && idx >= want_nth) {
                    if !did {
                        out.reserve(pat.len());
                        did = true;
                    }
                    out.extend_from_slice(&pat[write_pos..ms]);
                    for g in 0..ncaps {
                        cap_vec[g] = locs.get(g);
                    }
                    expand_subst_repl_slices(&cmd.repl, &cap_vec, pat, &mut out);
                    write_pos = me;
                    if !cmd.global {
                        break;
                    }
                }
            }
            let next_pos = if ms == me {
                match advance_after_empty(pat, me, wide_empty) {
                    Some(np) => np,
                    None => break,
                }
            } else {
                me
            };
            if next_pos > pat.len() {
                break;
            }
            match re.captures_read_at(&mut locs, pat, next_pos) {
                Some(nm) => m = nm,
                None => break,
            }
        }
        if did {
            out.extend_from_slice(&pat[write_pos..]);
            *pat = out;
        }
        return Ok(did);
        }
    }

    // Backreferences, expanded alternatives and NUL-delimited multiline matches.
    let mut record = 0..0;
    while let Some(caps) = re_ref.find_captures_at(pat, search_pos, &mut record)? {
        let (ms, me) = caps[0].unwrap();
        let skip_empty = ms == me && prev_nonempty && ms == prev_match_end;
        if !skip_empty {
            idx += 1;
            prev_nonempty = me > ms;
            prev_match_end = me;
            if idx == want_nth || (cmd.global && idx >= want_nth) {
                if !did {
                    out.reserve(pat.len());
                    did = true;
                }
                out.extend_from_slice(&pat[write_pos..ms]);
                if let Some(ref lit) = cmd.simple_repl {
                    out.extend_from_slice(lit);
                } else {
                    expand_subst_repl_slices(&cmd.repl, &caps, pat, &mut out);
                }
                write_pos = me;
                if !cmd.global {
                    break;
                }
            }
        }
        search_pos = if ms == me {
            match advance_after_empty(pat, me, wide_empty) {
                Some(np) => np,
                None => break,
            }
        } else {
            me
        };
        if search_pos > pat.len() {
            break;
        }
    }
    if did {
        out.extend_from_slice(&pat[write_pos..]);
        *pat = out;
    }
    Ok(did)
}

fn translate_bytes(pat: &[u8], tm: &TransMap) -> Vec<u8> {
    if let Some(lut) = tm.byte_lut {
        let mut out = Vec::with_capacity(pat.len());
        out.extend(pat.iter().map(|&b| lut[b as usize]));
        return out;
    }
    let map = &tm.pairs;
    let mut out = Vec::with_capacity(pat.len());
    let mut cbuf = [0u8; 4];
    let mut i = 0;
    while i < pat.len() {
        let b = pat[i];
        if b < 0x80 {
            let c = b as char;
            if let Some((_, to)) = map.iter().find(|(from, _)| *from == c) {
                out.extend_from_slice(to.encode_utf8(&mut cbuf).as_bytes());
            } else {
                out.push(b);
            }
            i += 1;
            continue;
        }
        let max_len = (pat.len() - i).min(4);
        let mut decoded = None;
        for len in 2..=max_len {
            if let Ok(s) = std::str::from_utf8(&pat[i..i + len]) {
                if let Some(ch) = s.chars().next() {
                    decoded = Some((ch, ch.len_utf8()));
                    break;
                }
            }
        }
        if let Some((c, len)) = decoded {
            if let Some((_, to)) = map.iter().find(|(from, _)| *from == c) {
                out.extend_from_slice(to.encode_utf8(&mut cbuf).as_bytes());
            } else {
                out.extend_from_slice(&pat[i..i + len]);
            }
            i += len;
        } else {
            // Raw invalid UTF-8 byte: preserve untouched
            out.push(b);
            i += 1;
        }
    }
    out
}

// ===================================================================== stream execution

trait SedInput: BufRead {
    fn rewind_unread(&mut self, _peeked: usize) {}
}

impl SedInput for std::io::Cursor<Vec<u8>> {}

impl SedInput for BufReader<File> {
    fn rewind_unread(&mut self, peeked: usize) {
        use std::io::{Seek, SeekFrom};
        // Seek on the file itself, since BufReader::seek adjusts for its buffer.
        let unread = self.buffer().len() + peeked;
        if unread != 0 {
            let _ = self.get_mut().seek(SeekFrom::Current(-(unread as i64)));
        }
    }
}

struct LineSource<'a> {
    files: Vec<(String, Option<PathBuf>)>, // None = stdin
    idx: usize,
    cur: Option<Box<dyn SedInput>>,
    cur_name: String,
    sep: u8,
    peeked: Option<(Vec<u8>, bool /* had_sep */, String /* filename */)>,
    io: &'a Io,
    abort_on_read_err: bool,
    had_read_err: bool,
    capacity: usize,
}

impl<'a> LineSource<'a> {
    fn from_bytes(input: Vec<u8>, sep: u8, io: &'a Io) -> Result<Self, String> {
        let mut s = LineSource {
            files: Vec::new(),
            idx: 0,
            cur: Some(Box::new(std::io::Cursor::new(input))),
            cur_name: "-".to_string(),
            sep,
            peeked: None,
            io,
            abort_on_read_err: false,
            had_read_err: false,
            capacity: 0,
        };
        s.fill_peek(None)?;
        Ok(s)
    }

    fn new(files: Vec<(String, Option<PathBuf>)>, sep: u8, stdin: Option<File>, io: &'a Io, abort_on_read_err: bool, unbuffered: bool) -> Result<Self, String> {
        let mut s = LineSource {
            files,
            idx: 0,
            cur: None,
            cur_name: "-".to_string(),
            sep,
            peeked: None,
            io,
            abort_on_read_err,
            had_read_err: false,
            capacity: if unbuffered { 1 } else { 64 * 1024 },
        };
        s.open_next(stdin)?;
        Ok(s)
    }

    fn open_next(&mut self, mut stdin: Option<File>) -> Result<bool, String> {
        while self.idx < self.files.len() {
            let (name, entry) = self.files[self.idx].clone();
            self.idx += 1;
            match entry {
                None => {
                    if let Some(f) = stdin.take().or_else(|| self.io.get_fd(0)?.try_clone().ok()) {
                        self.cur_name = name;
                        self.cur = Some(Box::new(BufReader::with_capacity(self.capacity, f)));
                        return Ok(true);
                    }
                }
                Some(p) => {
                    if let Some(fd_num) = sed_dev_fd(&name) {
                        if let Some(fd) = self.io.get_fd(fd_num) {
                            match fd.try_clone() {
                                Ok(f) => {
                                    self.cur_name = name;
                                    self.cur = Some(Box::new(BufReader::with_capacity(self.capacity, f)));
                                    return Ok(true);
                                }
                                Err(e) => {
                                    let msg = format!("can't read {}: {}", name, crate::shell::io_err_text(&e));
                                    if self.abort_on_read_err {
                                        return Err(msg);
                                    }
                                    self.io.errf(format_args!("sed: {}\n", msg));
                                    self.had_read_err = true;
                                    continue;
                                }
                            }
                        } else if cfg!(windows) || fd_num <= 2 {
                            let msg = format!("can't read {}: Bad file descriptor", name);
                            if self.abort_on_read_err {
                                return Err(msg);
                            }
                            self.io.errf(format_args!("sed: {}\n", msg));
                            self.had_read_err = true;
                            continue;
                        }
                    }
                    let opened = if path::invalid_prefix(&p) {
                        Err((false, format!("can't read {}: No such file or directory", name)))
                    } else {
                        sed_open_file(&p)
                    };
                    match opened {
                        Ok(f) => {
                            self.cur_name = name;
                            self.cur = Some(Box::new(BufReader::with_capacity(self.capacity, f)));
                            return Ok(true);
                        }
                        Err((true, msg)) => return Err(msg),
                        Err((false, msg)) => {
                            if self.abort_on_read_err {
                                return Err(msg);
                            }
                            self.io.errf(format_args!("sed: {}\n", msg));
                            self.had_read_err = true;
                            continue;
                        }
                    }
                }
            }
        }
        self.cur = None;
        Ok(false)
    }

    fn fill_peek(&mut self, stdin: Option<File>) -> Result<(), String> {
        let mut stdin = stdin;
        loop {
            if let Some(ref mut rd) = self.cur {
                let mut buf = Vec::new();
                let n = rd.read_until(self.sep, &mut buf).map_err(sed_read_error)?;
                if n > 0 {
                    let had_sep = buf.last() == Some(&self.sep);
                    if had_sep {
                        buf.pop();
                    }
                    self.peeked = Some((buf, had_sep, self.cur_name.clone()));
                    return Ok(());
                }
            }
            if !self.open_next(stdin.take())? {
                self.peeked = None;
                return Ok(());
            }
        }
    }

    fn next_line(&mut self) -> Result<Option<(Vec<u8>, bool, String)>, String> {
        if self.peeked.is_none() {
            self.fill_peek(None)?;
        }
        Ok(self.peeked.take())
    }

    // Only $ needs lookahead. In particular, -u 1q must leave the next
    // record with the caller, even when input comes from a pipe.
    fn at_end(&mut self) -> Result<bool, String> {
        if self.peeked.is_none() {
            self.fill_peek(None)?;
        }
        Ok(self.peeked.is_none())
    }
}

enum PendingAppend {
    Line(Vec<u8>),
    Raw(Vec<u8>),
    File(File),
}

fn copy_aux(mut f: File, buf: &mut Vec<u8>, out: &mut dyn Write) -> Result<(), String> {
    if buf.is_empty() { buf.resize(64 * 1024, 0); }
    loop {
        match f.read(buf) {
            Ok(0) => return Ok(()),
            Ok(n) => out.write_all(&buf[..n]).map_err(sed_write_error)?,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(sed_read_error(e)),
        }
    }
}

enum Flow {
    Next,
    DeleteCycle,
    RestartCycle,
    Branch(Option<String>),
    Quit(i32, bool),
    EndInput,
}

#[derive(Default)]
struct SedRun {
    posix: bool,
    // POSIXLY_CORRECT changes N at EOF without disabling GNU syntax.
    posixly_correct: bool,
    line_length: Option<usize>,
    // The file offsets and pending separators survive -s/-i file boundaries.
    wfiles: Vec<(String, BufWriter<File>, bool)>,
    quit: bool,
    unbuffered: bool,
}

struct ExecState<'a> {
    pat: Vec<u8>,
    had_sep: bool,
    unterminated_out: bool,
    hold: Vec<u8>,
    hold_had_sep: bool,
    line_no: usize,
    filename: String,
    subst_made: bool,
    quiet: bool,
    sep: u8,
    last_re: Option<SedRegex>,
    appends: Vec<PendingAppend>,
    aux_buf: Vec<u8>,
    run: &'a mut SedRun,
    rfiles: Vec<(String, Option<BufReader<File>>)>,
    out: &'a mut dyn Write,
    src: &'a mut LineSource<'a>,
    io: &'a Io,
    cwd: PathBuf,
    env_override: Option<&'a [(String, String)]>,
}

impl<'a> ExecState<'a> {
    fn finish_line(&mut self) -> std::io::Result<()> {
        if self.unterminated_out {
            self.out.write_all(&[self.sep])?;
            self.unterminated_out = false;
        }
        Ok(())
    }

    fn write_line(&mut self, s: &[u8], add_sep: bool) -> std::io::Result<()> {
        self.finish_line()?;
        self.out.write_all(s)?;
        if add_sep {
            self.out.write_all(&[self.sep])?;
            self.unterminated_out = false;
        } else {
            self.unterminated_out = true;
        }
        Ok(())
    }

    fn flush_appends(&mut self) -> Result<(), String> {
        if self.appends.is_empty() {
            return Ok(());
        }
        self.finish_line().map_err(sed_write_error)?;
        for a in self.appends.drain(..) {
            match a {
                PendingAppend::File(file) => copy_aux(file, &mut self.aux_buf, self.out)?,
                PendingAppend::Line(bytes) => {
                    self.out.write_all(&bytes).map_err(sed_write_error)?;
                    self.out.write_all(b"\n").map_err(sed_write_error)?;
                }
                PendingAppend::Raw(bytes) => {
                    self.out.write_all(&bytes).map_err(sed_write_error)?;
                }
            }
        }
        Ok(())
    }

    fn ensure_wfile(&mut self, fname: &str) -> Result<usize, String> {
        match self.run.wfiles.iter().position(|(k, _, _)| k == fname) {
            Some(i) => Ok(i),
            None => {
                let fd = sed_dev_fd(fname);
                let f = if let Some(file) = fd.and_then(|n| self.io.get_fd(n)) {
                    file.try_clone()
                } else if fd.is_some_and(|n| cfg!(windows) || n <= 2) {
                    return Err(format!("couldn't open file {}: Bad file descriptor", fname));
                } else {
                    let p = path::resolve(&self.cwd, fname);
                    crate::umask::open_create(&p, OpenOptions::new().create(true).write(true).truncate(true))
                }.map_err(|e| format!("couldn't open file {}: {}", fname, crate::shell::io_err_text(&e)))?;
                let buf = if self.run.unbuffered || fd.is_some() { BufWriter::with_capacity(0, f) } else { BufWriter::new(f) };
                self.run.wfiles.push((fname.to_string(), buf, false));
                Ok(self.run.wfiles.len() - 1)
            }
        }
    }

    fn preopen_wfiles(&mut self, cmds: &[Cmd]) -> Result<(), String> {
        for c in cmds {
            match &c.action {
                Action::Block(inner) => self.preopen_wfiles(inner)?,
                Action::WriteFile(f) | Action::WriteFirst(f) => { self.ensure_wfile(f)?; }
                Action::Subst(sc) => {
                    if let Some(ref wf) = sc.wfile {
                        self.ensure_wfile(wf)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn write_to_file(&mut self, fname: &str, first: bool) -> Result<(), String> {
        if matches!(sed_dev_fd(fname), Some(1 | 2)) {
            self.out.flush().map_err(sed_write_error)?;
        }
        let idx = self.ensure_wfile(fname)?;
        let (_, w, pending) = &mut self.run.wfiles[idx];
        let end = if first { memchr::memchr(self.sep, &self.pat) } else { None };
        if *pending {
            w.write_all(&[self.sep]).map_err(sed_write_error)?;
        }
        w.write_all(&self.pat[..end.unwrap_or(self.pat.len())]).map_err(sed_write_error)?;
        *pending = !self.had_sep && end.is_none();
        if !*pending {
            w.write_all(&[self.sep]).map_err(sed_write_error)?;
        }
        Ok(())
    }

    // GNU sed ignores an unavailable r/R input. Once opened, an I/O error
    // is fatal and must never be treated as an empty file or clean EOF.
    fn open_aux(&self, f: &str) -> Option<File> {
        if let Some(n) = sed_dev_fd(f) {
            if let Some(fd) = self.io.get_fd(n) {
                return fd.try_clone().ok();
            }
            if cfg!(windows) || n <= 2 {
                return None;
            }
        }
        path::open_read(&path::resolve(&self.cwd, f)).ok()
    }

    fn exec_block(&mut self, cmds: &mut [Cmd], seek_label: &mut Option<String>) -> Result<Flow, String> {
        let mut idx = 0;
        while idx < cmds.len() {
            if let Some(ref target) = *seek_label {
                match &mut cmds[idx].action {
                    Action::Label(l) if l == target => {
                        *seek_label = None;
                        idx += 1;
                        continue;
                    }
                    Action::Block(inner) => {
                        let f = self.exec_block(inner, seek_label)?;
                        if seek_label.is_some() {
                            idx += 1;
                            continue;
                        }
                        match f {
                            Flow::Next => {}
                            other => return Ok(other),
                        }
                        idx += 1;
                        continue;
                    }
                    _ => {
                        idx += 1;
                        continue;
                    }
                }
            }
            let addr = &mut cmds[idx].addr;
            let is_last = (matches!(addr.start, Some(Addr::Last)) || matches!(addr.end, Some(AddrEnd::Addr(Addr::Last))))
                && self.src.at_end()?;
            if !check_addr(addr, self.line_no, is_last, &self.pat, &mut self.last_re)? {
                idx += 1;
                continue;
            }
            match &mut cmds[idx].action {
                Action::Nop | Action::Label(_) => {}
                Action::Block(inner) => {
                    match self.exec_block(inner, seek_label)? {
                        Flow::Next => {}
                        Flow::Branch(lbl) => return Ok(Flow::Branch(lbl)),
                        other => return Ok(other),
                    }
                }
                Action::Subst(sc) => {
                    if apply_subst(sc, &mut self.pat, &mut self.last_re)? {
                        self.subst_made = true;
                        if sc.print_before_exec {
                            self.write_line(&self.pat.clone(), self.had_sep).map_err(sed_write_error)?;
                        }
                        if sc.exec {
                            let cmd_str = crate::shell::encode_raw_bytes(&self.pat);
                            let mut out_b = self.run_sed_exec(&cmd_str)?;
                            if out_b.last() == Some(&self.sep) {
                                out_b.pop();
                            }
                            self.pat = out_b;
                        }
                        if sc.print {
                            let p = self.pat.clone();
                            let hs = self.had_sep;
                            self.write_line(&p, hs).map_err(sed_write_error)?;
                        }
                        if let Some(ref wf) = sc.wfile {
                            self.write_to_file(wf, false)?;
                        }
                    }
                }
                Action::Delete => return Ok(Flow::DeleteCycle),
                Action::DeleteFirst => {
                    if let Some(nl) = self.pat.iter().position(|&b| b == self.sep) {
                        self.pat.drain(..=nl);
                        return Ok(Flow::RestartCycle);
                    } else {
                        return Ok(Flow::DeleteCycle);
                    }
                }
                Action::Print => {
                    let p = self.pat.clone();
                    let hs = self.had_sep;
                    self.write_line(&p, hs).map_err(sed_write_error)?;
                }
                Action::PrintFirst => {
                    let (first, add_sep) = match self.pat.iter().position(|&b| b == self.sep) {
                        Some(end) => (self.pat[..end].to_vec(), true),
                        None => (self.pat.clone(), self.had_sep),
                    };
                    self.write_line(&first, add_sep).map_err(sed_write_error)?;
                }
                Action::Append(t) => match t {
                    Some(bytes) => self.appends.push(PendingAppend::Line(bytes.clone())),
                    None => self.appends.push(PendingAppend::Raw(Vec::new())),
                },
                Action::Insert(t) => {
                    if let Some(bytes) = t {
                        let s = bytes.clone();
                        self.write_line(&s, true).map_err(sed_write_error)?;
                    }
                }
                Action::Change(t) => {
                    if !cmds[idx].addr.in_range {
                        if let Some(bytes) = t {
                            let s = bytes.clone();
                            self.write_line(&s, true).map_err(sed_write_error)?;
                        }
                    }
                    return Ok(Flow::DeleteCycle);
                }
                Action::Quit(code, print_pat) => return Ok(Flow::Quit(*code, *print_pat)),
                Action::LineNum => {
                    let s = format!("{}", self.line_no);
                    self.write_line(s.as_bytes(), true).map_err(sed_write_error)?;
                }
                Action::Filename => {
                    let s = crate::shell::decode_raw_bytes(&self.filename).into_owned();
                    self.write_line(&s, true).map_err(sed_write_error)?;
                }
                Action::Trans(map) => {
                    self.pat = translate_bytes(&self.pat, map);
                }
                Action::Next => {
                    if !self.quiet {
                        let p = self.pat.clone();
                        let hs = self.had_sep;
                        self.write_line(&p, hs).map_err(sed_write_error)?;
                    }
                    self.flush_appends()?;
                    match self.src.next_line()? {
                        Some((nl, hs, fname)) => {
                            self.pat = nl;
                            self.had_sep = hs;
                            self.filename = fname;
                            self.line_no += 1;
                            self.subst_made = false;
                        }
                        None => return Ok(Flow::EndInput),
                    }
                }
                Action::NextAppend => {
                    match self.src.next_line()? {
                        Some((nl, hs, fname)) => {
                            self.flush_appends()?;
                            const MAX_SED_SPACE: usize = 64 * 1024 * 1024;
                            if self.pat.len().saturating_add(1).saturating_add(nl.len()) > MAX_SED_SPACE {
                                return Err("pattern space size limit exceeded".into());
                            }
                            self.pat.push(self.sep);
                            self.pat.extend_from_slice(&nl);
                            self.had_sep = hs;
                            self.filename = fname;
                            self.line_no += 1;
                            self.subst_made = false;
                        }
                        None => {
                            if !self.quiet && !self.run.posix && !self.run.posixly_correct {
                                let p = self.pat.clone();
                                let hs = self.had_sep;
                                self.write_line(&p, hs).map_err(sed_write_error)?;
                            }
                            self.flush_appends()?;
                            return Ok(Flow::EndInput);
                        }
                    }
                }
                Action::HoldCopy => {
                    self.hold = self.pat.clone();
                    self.hold_had_sep = self.had_sep;
                }
                Action::HoldAppend => {
                    const MAX_SED_SPACE: usize = 64 * 1024 * 1024;
                    if self.hold.len().saturating_add(1).saturating_add(self.pat.len()) > MAX_SED_SPACE {
                        return Err("hold space size limit exceeded".into());
                    }
                    self.hold.push(self.sep);
                    self.hold.extend_from_slice(&self.pat);
                    self.hold_had_sep = self.had_sep;
                }
                Action::GetCopy => {
                    self.pat = self.hold.clone();
                    self.had_sep = self.hold_had_sep;
                }
                Action::GetAppend => {
                    const MAX_SED_SPACE: usize = 64 * 1024 * 1024;
                    if self.pat.len().saturating_add(1).saturating_add(self.hold.len()) > MAX_SED_SPACE {
                        return Err("pattern space size limit exceeded".into());
                    }
                    self.pat.push(self.sep);
                    self.pat.extend_from_slice(&self.hold);
                    self.had_sep = self.hold_had_sep;
                }
                Action::Exchange => {
                    std::mem::swap(&mut self.pat, &mut self.hold);
                    std::mem::swap(&mut self.had_sep, &mut self.hold_had_sep);
                }
                Action::Branch(lbl) => return Ok(Flow::Branch(lbl.clone())),
                Action::BranchIf(lbl, on_subst) => {
                    let cond = if *on_subst { self.subst_made } else { !self.subst_made };
                    self.subst_made = false;
                    if cond {
                        return Ok(Flow::Branch(lbl.clone()));
                    }
                }
                Action::WriteFile(f) => self.write_to_file(f, false)?,
                Action::WriteFirst(f) => self.write_to_file(f, true)?,
                Action::ReadFile(f, prepend) => {
                    if let Some(reader) = self.open_aux(f) {
                        if *prepend {
                            copy_aux(reader, &mut self.aux_buf, self.out)?;
                        } else {
                            self.appends.push(PendingAppend::File(reader));
                        }
                    }
                }
                Action::ReadLine(f) => {
                    let ridx = match self.rfiles.iter().position(|(k, _)| k == f) {
                        Some(i) => i,
                        None => {
                            let reader = self.open_aux(f).map(BufReader::new);
                            self.rfiles.push((f.clone(), reader));
                            self.rfiles.len() - 1
                        }
                    };
                    if let Some(ref mut br) = self.rfiles[ridx].1 {
                        let mut line = Vec::new();
                        if br.read_until(self.sep, &mut line).map_err(sed_read_error)? == 0 {
                            self.rfiles[ridx].1 = None;
                        } else {
                            self.appends.push(PendingAppend::Raw(line));
                        }
                    }
                }
                Action::Exec(cmd_opt) => {
                    let cmd_str = match cmd_opt {
                        Some(s) => s.clone(),
                        None => crate::shell::encode_raw_bytes(&self.pat),
                    };
                    let out_b = self.run_sed_exec(&cmd_str)?;
                    if cmd_opt.is_some() {
                        if !out_b.is_empty() {
                            if self.unterminated_out {
                                self.out.write_all(&[self.sep]).map_err(sed_write_error)?;
                                self.unterminated_out = false;
                            }
                            self.out.write_all(&out_b).map_err(sed_write_error)?;
                        }
                    } else {
                        let mut out_b = out_b;
                        if out_b.last() == Some(&self.sep) {
                            out_b.pop();
                        }
                        self.pat = out_b;
                    }
                }
                Action::List(width_opt) => {
                    let width = width_opt.or(self.run.line_length).unwrap_or(70);
                    let mut out_s = String::new();
                    let mut col = 0usize;
                    let mut push_tok = |tok: &str| {
                        if width > 0 && col + tok.len() >= width {
                            out_s.push_str("\\\n");
                            col = 0;
                        }
                        out_s.push_str(tok);
                        col += tok.len();
                    };
                    let mut oct_buf = [0u8; 4];
                    for &b in &self.pat {
                        match b {
                            b'\\' => push_tok("\\\\"),
                            b'\n' => push_tok("\\n"),
                            b'\t' => push_tok("\\t"),
                            b'\r' => push_tok("\\r"),
                            0x07 => push_tok("\\a"),
                            0x08 => push_tok("\\b"),
                            0x0c => push_tok("\\f"),
                            0x0b => push_tok("\\v"),
                            0x20..=0x7e => {
                                let ch = [b];
                                push_tok(std::str::from_utf8(&ch).unwrap());
                            }
                            _ => {
                                oct_buf[0] = b'\\';
                                oct_buf[1] = b'0' + ((b >> 6) & 7);
                                oct_buf[2] = b'0' + ((b >> 3) & 7);
                                oct_buf[3] = b'0' + (b & 7);
                                push_tok(std::str::from_utf8(&oct_buf).unwrap());
                            }
                        }
                    }
                    // GNU folds before a token, even the first oversized
                    // escape. The final '$' always follows the last token.
                    out_s.push('$');
                    self.write_line(out_s.as_bytes(), true).map_err(sed_write_error)?;
                }
                Action::Zap => self.pat.clear(),
            }
            idx += 1;
        }
        Ok(Flow::Next)
    }

    fn run_sed_exec(&mut self, cmd_str: &str) -> Result<Vec<u8>, String> {
        self.out.flush().map_err(sed_write_error)?;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut c = crate::proc::inherited_command(exe);
        c.arg("-c").arg(cmd_str).current_dir(&self.cwd);
        crate::umask::apply_to_command(&mut c);
        if let Some(ev) = self.env_override {
            c.env_clear();
            for (k, v) in ev {
                c.env(k, v);
            }
        } else if !crate::shell::INHERITED_ENCODED.load(std::sync::atomic::Ordering::Relaxed) {
            c.env_clear();
            for (k, v) in std::env::vars_os() {
                c.env(k, crate::shell::encode_os_str(&v, false));
            }
        }
        c.env_remove("FLASH_SH_APPLET");
        c.env("FLASH_SH_ENCODED", "1");
        let (mut child, mut pipe) =
            crate::shell::spawn_piped(&mut c, self.io, 1).map_err(|e| e.to_string())?;
        let mut output = Vec::new();
        let read = std::io::Read::read_to_end(&mut pipe, &mut output);
        drop(pipe);
        let status = child.wait();
        crate::proc::unregister(child.id());
        read.and(status).map_err(|e| e.to_string())?;
        Ok(output)
    }
}

fn run_stream(
    cmds: &mut [Cmd],
    quiet: bool,
    sep: u8,
    files: Vec<(String, Option<PathBuf>)>,
    stdin: Option<File>,
    out: &mut dyn Write,
    cwd: PathBuf,
    io: &Io,
    abort_on_read_err: bool,
    unterminated_out: &mut bool,
    env_override: Option<&[(String, String)]>,
    run: &mut SedRun,
) -> Result<i32, String> {
    let mut src = LineSource::new(files, sep, stdin, io, abort_on_read_err, run.unbuffered)?;
    run_stream_src(cmds, quiet, sep, &mut src, out, cwd, io, unterminated_out, env_override, run)
}

fn run_stream_src<'a>(
    cmds: &mut [Cmd],
    quiet: bool,
    sep: u8,
    src: &'a mut LineSource<'a>,
    out: &'a mut dyn Write,
    cwd: PathBuf,
    io: &'a Io,
    unterminated_out: &mut bool,
    env_override: Option<&'a [(String, String)]>,
    run: &'a mut SedRun,
) -> Result<i32, String> {
    let mut st = ExecState {
        pat: Vec::new(),
        had_sep: true,
        unterminated_out: *unterminated_out,
        hold: Vec::new(),
        hold_had_sep: true,
        line_no: 0,
        filename: "-".to_string(),
        subst_made: false,
        quiet,
        sep,
        last_re: None,
        appends: Vec::new(),
        aux_buf: Vec::new(),
        run,
        rfiles: Vec::new(),
        out,
        src,
        io,
        cwd,
        env_override,
    };
    st.preopen_wfiles(cmds)?;
    let mut status = 0;
    'input: while let Some((line, had_sep, fname)) = st.src.next_line()? {
        st.pat = line;
        st.had_sep = had_sep;
        st.filename = fname;
        st.line_no += 1;
        st.subst_made = false;
        let mut seek: Option<String> = None;
        let mut guard = 0usize;
        'cycle: loop {
            guard += 1;
            if guard > 100_000 {
                return Err("branch loop limit exceeded".into());
            }
            match st.exec_block(cmds, &mut seek)? {
                Flow::Next | Flow::Branch(None) => {
                    if !st.quiet {
                        let p = std::mem::take(&mut st.pat);
                        st.write_line(&p, st.had_sep).map_err(sed_write_error)?;
                    }
                    st.flush_appends()?;
                    break 'cycle;
                }
                Flow::DeleteCycle => {
                    st.flush_appends()?;
                    break 'cycle;
                }
                Flow::RestartCycle => seek = None,
                Flow::Branch(Some(lbl)) => seek = Some(lbl),
                Flow::EndInput => break 'input,
                Flow::Quit(code, print_pat) => {
                    if print_pat && !st.quiet {
                        let p = std::mem::take(&mut st.pat);
                        st.write_line(&p, true).map_err(sed_write_error)?;
                    }
                    if print_pat {
                        st.finish_line().map_err(sed_write_error)?;
                        st.flush_appends()?;
                    }
                    if st.src.cur_name == "-" || sed_dev_fd(&st.src.cur_name) == Some(0) {
                        let peeked = st.src.peeked.as_ref().map_or(0, |(line, sep, _)| line.len() + usize::from(*sep));
                        if let Some(rd) = &mut st.src.cur { rd.rewind_unread(peeked); }
                    }
                    st.run.quit = true;
                    status = code;
                    break 'input;
                }
            }
        }
    }
    *unterminated_out = st.unterminated_out;
    for (_, wf, _) in &mut st.run.wfiles {
        wf.flush().map_err(sed_write_error)?;
    }
    st.out.flush().map_err(sed_write_error)?;
    Ok(if status == 0 && st.src.had_read_err { 2 } else { status })
}

#[cold]
fn sed_read_error(e: std::io::Error) -> String {
    format!("read error: {}", crate::shell::io_err_text(&e))
}

#[cold]
fn sed_write_error(e: std::io::Error) -> String {
    if is_broken_pipe(&e) { "Broken pipe".into() } else { format!("write error: {}", crate::shell::io_err_text(&e)) }
}

fn is_broken_pipe(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::BrokenPipe || e.raw_os_error() == Some(232)
}

/// Write `repl` parts directly into a byte writer using pre-populated `CaptureLocations`.
#[inline]
fn write_repl_locs(
    parts: &[SubstRepl],
    locs: &CaptureLocations,
    sb: &[u8],
    out: &mut dyn Write,
) -> std::io::Result<()> {
    let mut state = CaseState::default();
    let mut styled: Vec<u8> = Vec::new();
    for p in parts {
        match p {
            SubstRepl::Lit(lit) => {
                if state.is_plain() {
                    out.write_all(lit)?;
                } else {
                    styled.clear();
                    push_styled_bytes(lit, &mut state, &mut styled);
                    out.write_all(&styled)?;
                }
            }
            SubstRepl::Group(g) => {
                if let Some((gs, ge)) = locs.get(*g) {
                    if state.is_plain() {
                        out.write_all(&sb[gs..ge])?;
                    } else {
                        styled.clear();
                        push_styled_bytes(&sb[gs..ge], &mut state, &mut styled);
                        out.write_all(&styled)?;
                    }
                }
            }
            SubstRepl::Case(c, ascii) => state.apply(*c, *ascii),
        }
    }
    Ok(())
}

/// Append `repl` parts directly into a byte `Vec` using pre-populated `CaptureLocations`.
#[inline]
fn push_repl_locs(parts: &[SubstRepl], locs: &CaptureLocations, sb: &[u8], dst: &mut Vec<u8>) {
    let mut state = CaseState::default();
    for p in parts {
        match p {
            SubstRepl::Lit(lit) => {
                if state.is_plain() {
                    dst.extend_from_slice(lit);
                } else {
                    push_styled_bytes(lit, &mut state, dst);
                }
            }
            SubstRepl::Group(g) => {
                if let Some((gs, ge)) = locs.get(*g) {
                    if state.is_plain() {
                        dst.extend_from_slice(&sb[gs..ge]);
                    } else {
                        push_styled_bytes(&sb[gs..ge], &mut state, dst);
                    }
                }
            }
            SubstRepl::Case(c, ascii) => state.apply(*c, *ascii),
        }
    }
}

#[inline]
fn is_plain_lit_pat(fast: &FastRegex) -> bool {
    !fast.icase
        && !fast.raw_pat.is_empty()
        && !fast.raw_pat.as_bytes().iter().any(|&b| b == b'\n' || b"^$.[]|()*+?{}\\".contains(&b))
}

#[inline]
fn is_plain_ascii_icase_lit_pat(fast: &FastRegex) -> bool {
    fast.icase
        && !fast.raw_pat.is_empty()
        && fast.raw_pat.is_ascii()
        && !fast.raw_pat.as_bytes().iter().any(|&b| b == b'\n' || b"^$.[]|()*+?{}\\".contains(&b))
}

/// If `fast` is case-sensitive and has the shape `PREFIX(INNER)SUFFIX` with plain literal
/// `PREFIX` and `SUFFIX` (fixed byte lengths) and a single capturing group `(INNER)` containing
/// no nested `(` or `(?:...)`, returns `Some((prefix_len, suffix_len))` so group 1 can be sliced
/// directly from a pure-DFA `find` match without invoking the NFA capture engine.
fn single_fixed_capture_offsets(fast: &FastRegex, repl: &[SubstRepl]) -> Option<(usize, usize)> {
    if fast.icase {
        return None;
    }
    if repl.iter().any(|p| matches!(p, SubstRepl::Group(g) if *g > 1)) {
        return None;
    }
    let bs = fast.raw_pat.as_bytes();
    let mut open = None;
    for (i, &b) in bs.iter().enumerate() {
        if b == b'(' {
            open = Some(i);
            break;
        }
        if b == b'\n' || b"^$.[]|)*+?{}\\".contains(&b) {
            return None;
        }
    }
    let open = open?;
    if bs.get(open + 1) == Some(&b'?') {
        return None;
    }
    // Scan inner group to its matching ')' (respecting [...] and \ escapes; reject nested '(').
    let mut i = open + 1;
    let mut in_class = false;
    let mut close = None;
    while i < bs.len() {
        let b = bs[i];
        if b == b'\\' {
            i += 2;
            continue;
        }
        if in_class {
            if b == b']' {
                in_class = false;
            }
        } else {
            match b {
                b'[' => {
                    in_class = true;
                    if bs.get(i + 1) == Some(&b'^') {
                        i += 1;
                    }
                    if bs.get(i + 1) == Some(&b']') {
                        i += 1;
                    }
                }
                b'(' => return None,
                b')' => {
                    close = Some(i);
                    break;
                }
                _ => {}
            }
        }
        i += 1;
    }
    let close = close?;
    // Suffix after ')' must be a plain literal (no quantifier on the group, no alternation, no meta).
    let suffix = &bs[close + 1..];
    if suffix.iter().any(|&b| b == b'\n' || b"^$.[]|()*+?{}\\".contains(&b)) {
        return None;
    }
    Some((open, suffix.len()))
}

/// If `fast` is case-sensitive and has the shape `PREFIX(CLASS)SUFFIX` where `PREFIX` is a
/// non-empty plain literal, `CLASS` is an ASCII `[...]+` / `[^...]+` class accepted by
/// `parse_sed_ascii_class_plus`, and `SUFFIX` is a plain literal not starting with a byte in
/// `CLASS` (guaranteeing zero backtracking), returns `(prefix, lut, suffix)` so matching runs
/// via SIMD `memmem` + 256-byte LUT completely bypassing the regex engine.
fn parse_sed_prefix_class_cap<'a>(fast: &'a FastRegex, repl: &[SubstRepl]) -> Option<(&'a [u8], Box<[bool; 256]>, &'a [u8])> {
    if fast.icase || repl.iter().any(|p| matches!(p, SubstRepl::Group(g) if *g > 1)) {
        return None;
    }
    let bs = fast.raw_pat.as_bytes();
    let open = bs.iter().position(|&b| b == b'(')?;
    if open == 0 {
        return None;
    }
    let prefix = &bs[..open];
    if prefix.iter().any(|&b| b == b'\n' || b"^$.[]|)*+?{}\\".contains(&b)) {
        return None;
    }
    if bs.get(open + 1) == Some(&b'?') {
        return None;
    }
    let mut i = open + 1;
    let mut in_class = false;
    let mut close = None;
    while i < bs.len() {
        let b = bs[i];
        if b == b'\\' {
            i += 2;
            continue;
        }
        if in_class {
            if b == b']' {
                in_class = false;
            }
        } else {
            match b {
                b'[' => {
                    in_class = true;
                    if bs.get(i + 1) == Some(&b'^') { i += 1; }
                    if bs.get(i + 1) == Some(&b']') { i += 1; }
                }
                b'(' => return None,
                b')' => {
                    close = Some(i);
                    break;
                }
                _ => {}
            }
        }
        i += 1;
    }
    let close = close?;
    let inner = std::str::from_utf8(&bs[open + 1..close]).ok()?;
    let mut lut = parse_sed_ascii_class_plus(inner, false)?;
    lut[b'\n' as usize] = false;
    let suffix = &bs[close + 1..];
    if suffix.iter().any(|&b| b == b'\n' || b"^$.[]|()*+?{}\\".contains(&b)) {
        return None;
    }
    if !suffix.is_empty() && lut[suffix[0] as usize] {
        return None;
    }
    Some((prefix, lut, suffix))
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn subst_prefix_class_cap_chunk(
    src: &[u8],
    finder: &memchr::memmem::Finder<'_>,
    pre_len: usize,
    lut: &[bool; 256],
    suf: &[u8],
    repl: &[SubstRepl],
    global: bool,
    dst: &mut Vec<u8>,
) -> bool {
    let mut changed = false;
    let mut write_pos = 0usize;
    let mut search_pos = 0usize;
    let suf_len = suf.len();
    while search_pos < src.len() {
        let Some(rel) = finder.find(&src[search_pos..]) else { break };
        let ms = search_pos + rel;
        let g_start = ms + pre_len;
        if g_start >= src.len() || !lut[src[g_start] as usize] {
            search_pos = ms + 1;
            continue;
        }
        let mut g_end = g_start + 1;
        while g_end < src.len() && lut[src[g_end] as usize] {
            g_end += 1;
        }
        let me = g_end + suf_len;
        if suf_len > 0 && (me > src.len() || &src[g_end..me] != suf) {
            search_pos = ms + 1;
            continue;
        }
        if !changed {
            dst.clear();
            changed = true;
        }
        dst.extend_from_slice(&src[write_pos..ms]);
        push_repl_fixed_cap(repl, src, ms, me, pre_len, suf_len, dst);
        write_pos = me;
        search_pos = if global {
            me
        } else {
            match memchr::memchr(b'\n', &src[me..]) {
                Some(r) => me + r + 1,
                None => break,
            }
        };
    }
    if changed {
        dst.extend_from_slice(&src[write_pos..]);
    }
    changed
}

/// If `fast` is case-sensitive and has the shape `PRE(G1)MID(G2)SUF` with plain-literal
/// `PRE`/`SUF`, a single ASCII literal byte `MID`, and `G1` being an ASCII bracket class
/// `[...]+` / `[^...]+` / `\d+` guaranteed not to contain `MID` (and `G2` containing no nested `(`),
/// returns `Some((pre_len, mid_byte, suf_len))` so both capture groups can be sliced directly
/// from a pure-DFA `find` match via `memchr(mid_byte)` without invoking the NFA capture engine.
fn two_fixed_delim_captures(fast: &FastRegex, repl: &[SubstRepl]) -> Option<(usize, u8, usize)> {
    if fast.icase {
        return None;
    }
    if repl.iter().any(|p| matches!(p, SubstRepl::Group(g) if *g > 2)) {
        return None;
    }
    let bs = fast.raw_pat.as_bytes();
    let mut open1 = None;
    for (i, &b) in bs.iter().enumerate() {
        if b == b'(' {
            open1 = Some(i);
            break;
        }
        if b == b'\n' || b"^$.[]|)*+?{}\\".contains(&b) {
            return None;
        }
    }
    let open1 = open1?;
    if bs.get(open1 + 1) == Some(&b'?') {
        return None;
    }
    // Find closing ')' of group 1 (no nested '(').
    let mut i = open1 + 1;
    let mut in_class = false;
    let mut close1 = None;
    while i < bs.len() {
        let b = bs[i];
        if b == b'\\' {
            i += 2;
            continue;
        }
        if in_class {
            if b == b']' {
                in_class = false;
            }
        } else {
            match b {
                b'[' => {
                    in_class = true;
                    if bs.get(i + 1) == Some(&b'^') {
                        i += 1;
                    }
                    if bs.get(i + 1) == Some(&b']') {
                        i += 1;
                    }
                }
                b'(' => return None,
                b')' => {
                    close1 = Some(i);
                    break;
                }
                _ => {}
            }
        }
        i += 1;
    }
    let close1 = close1?;
    let g1 = &bs[open1 + 1..close1];
    // Expect a single plain ASCII delimiter byte immediately followed by '('.
    let &mid = bs.get(close1 + 1)?;
    if mid >= 0x80 || mid == b'\n' || b"^$.[]|()*+?{}\\".contains(&mid) {
        return None;
    }
    if bs.get(close1 + 2) != Some(&b'(') || bs.get(close1 + 3) == Some(&b'?') {
        return None;
    }
    // Verify g1 is a simple ASCII class (`[...]+` / `[^...]+` / `\d+`) that cannot match `mid`.
    let g1_excludes_mid = if g1 == b"\\d+" || g1 == b"\\d*" {
        !mid.is_ascii_digit()
    } else if g1.len() >= 4 && g1[0] == b'[' && g1[g1.len() - 2] == b']' && matches!(g1[g1.len() - 1], b'+' | b'*') {
        let mut body = &g1[1..g1.len() - 2];
        let neg = if body.first() == Some(&b'^') {
            body = &body[1..];
            true
        } else {
            false
        };
        if body.is_empty() || body.iter().any(|&b| b >= 0x80 || b == b'\\' || b == b']') || body.windows(2).any(|w| w == b"[:") {
            false
        } else {
            let mut in_set = false;
            let mut k = 0usize;
            let mut ok = true;
            while k < body.len() {
                if k + 2 < body.len() && body[k + 1] == b'-' {
                    let (lo, hi) = (body[k], body[k + 2]);
                    if lo > hi {
                        ok = false;
                        break;
                    }
                    if mid >= lo && mid <= hi {
                        in_set = true;
                    }
                    k += 3;
                } else {
                    if body[k] == mid {
                        in_set = true;
                    }
                    k += 1;
                }
            }
            ok && if neg { in_set } else { !in_set }
        }
    } else {
        false
    };
    if !g1_excludes_mid {
        return None;
    }
    // Find closing ')' of group 2 (no nested '(').
    let mut j = close1 + 3;
    in_class = false;
    let mut close2 = None;
    while j < bs.len() {
        let b = bs[j];
        if b == b'\\' {
            j += 2;
            continue;
        }
        if in_class {
            if b == b']' {
                in_class = false;
            }
        } else {
            match b {
                b'[' => {
                    in_class = true;
                    if bs.get(j + 1) == Some(&b'^') {
                        j += 1;
                    }
                    if bs.get(j + 1) == Some(&b']') {
                        j += 1;
                    }
                }
                b'(' => return None,
                b')' => {
                    close2 = Some(j);
                    break;
                }
                _ => {}
            }
        }
        j += 1;
    }
    let close2 = close2?;
    let suffix = &bs[close2 + 1..];
    if suffix.iter().any(|&b| b == b'\n' || b"^$.[]|()*+?{}\\".contains(&b)) {
        return None;
    }
    Some((open1, mid, suffix.len()))
}

/// If `fast` is case-sensitive and has the shape `(CLASS1)MID(CLASS2)` where `CLASS1` and
/// `CLASS2` are ASCII `[...]+` / `[^...]+` / `\d+` classes accepted by
/// `parse_sed_ascii_class_plus`, `MID` is a single plain ASCII delimiter byte excluded from
/// both classes (guaranteeing zero backtracking and exact leftmost-longest matching even when
/// `CLASS1` and `CLASS2` overlap), returns `(lut1, mid, lut2)` so matching runs via SIMD
/// `memchr(mid)` + 256-byte LUT expansion completely bypassing the regex engine.
fn parse_sed_two_class_delim_cap(fast: &FastRegex, repl: &[SubstRepl]) -> Option<(Box<[bool; 256]>, u8, Box<[bool; 256]>)> {
    if fast.icase || repl.iter().any(|p| matches!(p, SubstRepl::Group(g) if *g > 2)) {
        return None;
    }
    let bs = fast.raw_pat.as_bytes();
    if bs.first() != Some(&b'(') || bs.get(1) == Some(&b'?') || bs.last() != Some(&b')') {
        return None;
    }
    let mut i = 1usize;
    let mut in_class = false;
    let mut close1 = None;
    while i < bs.len() {
        let b = bs[i];
        if b == b'\\' {
            i += 2;
            continue;
        }
        if in_class {
            if b == b']' { in_class = false; }
        } else {
            match b {
                b'[' => {
                    in_class = true;
                    if bs.get(i + 1) == Some(&b'^') { i += 1; }
                    if bs.get(i + 1) == Some(&b']') { i += 1; }
                }
                b'(' => return None,
                b')' => { close1 = Some(i); break; }
                _ => {}
            }
        }
        i += 1;
    }
    let close1 = close1?;
    let &mid = bs.get(close1 + 1)?;
    if mid >= 0x80 || mid == b'\n' || b"^$.[]|()*+?{}\\".contains(&mid) {
        return None;
    }
    if bs.get(close1 + 2) != Some(&b'(') || bs.get(close1 + 3) == Some(&b'?') {
        return None;
    }
    let mut j = close1 + 3;
    in_class = false;
    let mut close2 = None;
    while j < bs.len() {
        let b = bs[j];
        if b == b'\\' {
            j += 2;
            continue;
        }
        if in_class {
            if b == b']' { in_class = false; }
        } else {
            match b {
                b'[' => {
                    in_class = true;
                    if bs.get(j + 1) == Some(&b'^') { j += 1; }
                    if bs.get(j + 1) == Some(&b']') { j += 1; }
                }
                b'(' => return None,
                b')' => { close2 = Some(j); break; }
                _ => {}
            }
        }
        j += 1;
    }
    let close2 = close2?;
    if close2 + 1 != bs.len() {
        return None;
    }
    let g1_str = std::str::from_utf8(&bs[1..close1]).ok()?;
    let g2_str = std::str::from_utf8(&bs[close1 + 3..close2]).ok()?;
    let mut lut1 = parse_sed_ascii_class_plus(g1_str, false)?;
    let mut lut2 = parse_sed_ascii_class_plus(g2_str, false)?;
    lut1[b'\n' as usize] = false;
    lut2[b'\n' as usize] = false;
    if lut1[mid as usize] {
        return None;
    }
    Some((lut1, mid, lut2))
}

#[inline]
fn is_neg_single_lut(lut: &[bool; 256], excl: u8) -> bool {
    let mut b = 0usize;
    while b < 256 {
        let want = b != excl as usize && b != b'\n' as usize;
        if lut[b] != want {
            return false;
        }
        b += 1;
    }
    true
}

/// Detects `^(CLASS1)MID(CLASS2)(TAIL_DELIM)?(.*|\(\.\*\))$?` where `CLASS1` and `CLASS2` are
/// ASCII `[...]+` / `[^...]+` classes, `MID` is a plain ASCII byte excluded from `CLASS1`
/// and `CLASS2`, and optional `TAIL_DELIM` is a plain ASCII byte excluded from `CLASS2`.
/// Pinning at `^` eliminates scanning and trailing `.*` / `(.*)` consumes the rest of the line in O(1).
fn parse_sed_anchored_two_class_delim_rest(
    fast: &FastRegex,
    repl: &[SubstRepl],
    nth: usize,
) -> Option<(Box<[bool; 256]>, u8, Box<[bool; 256]>, Option<u8>, bool)> {
    if fast.icase || nth > 1 {
        return None;
    }
    let mut bs = fast.raw_pat.as_bytes();
    if bs.first() != Some(&b'^') {
        return None;
    }
    bs = &bs[1..];
    if bs.last() == Some(&b'$') && bs.get(bs.len().wrapping_sub(2)) != Some(&b'\\') {
        bs = &bs[..bs.len() - 1];
    }
    let (cap_rest, bs) = if bs.len() >= 10 && &bs[bs.len() - 4..] == b"(.*)" {
        (true, &bs[..bs.len() - 4])
    } else if bs.len() >= 8 && &bs[bs.len() - 2..] == b".*" {
        (false, &bs[..bs.len() - 2])
    } else {
        return None;
    };
    let max_g = if cap_rest { 3 } else { 2 };
    if repl.iter().any(|p| matches!(p, SubstRepl::Group(g) if *g > max_g)) {
        return None;
    }
    if bs.first() != Some(&b'(') || bs.get(1) == Some(&b'?') {
        return None;
    }
    let find_close = |slice: &[u8], start: usize| -> Option<usize> {
        let mut idx = start;
        let mut in_class = false;
        while idx < slice.len() {
            let b = slice[idx];
            if b == b'\\' {
                idx += 2;
                continue;
            }
            if in_class {
                if b == b']' { in_class = false; }
            } else {
                match b {
                    b'[' => {
                        in_class = true;
                        if slice.get(idx + 1) == Some(&b'^') { idx += 1; }
                        if slice.get(idx + 1) == Some(&b']') { idx += 1; }
                    }
                    b'(' => return None,
                    b')' => return Some(idx),
                    _ => {}
                }
            }
            idx += 1;
        }
        None
    };
    let close1 = find_close(bs, 1)?;
    let &mid = bs.get(close1 + 1)?;
    if mid >= 0x80 || mid == b'\n' || b"^$.[]|()*+?{}\\".contains(&mid) {
        return None;
    }
    if bs.get(close1 + 2) != Some(&b'(') || bs.get(close1 + 3) == Some(&b'?') {
        return None;
    }
    let close2 = find_close(bs, close1 + 3)?;
    let tail_delim = if close2 + 1 == bs.len() {
        None
    } else if close2 + 2 == bs.len() {
        let d2 = bs[close2 + 1];
        if d2 >= 0x80 || d2 == b'\n' || b"^$.[]|()*+?{}\\".contains(&d2) {
            return None;
        }
        Some(d2)
    } else {
        return None;
    };
    let g1_str = std::str::from_utf8(&bs[1..close1]).ok()?;
    let g2_str = std::str::from_utf8(&bs[close1 + 3..close2]).ok()?;
    let mut lut1 = parse_sed_ascii_class_plus(g1_str, false)?;
    let mut lut2 = parse_sed_ascii_class_plus(g2_str, false)?;
    lut1[b'\n' as usize] = false;
    lut2[b'\n' as usize] = false;
    if lut1[mid as usize] || lut2[mid as usize] {
        return None;
    }
    if let Some(d2) = tail_delim {
        if lut2[d2 as usize] {
            return None;
        }
    }
    Some((lut1, mid, lut2, tail_delim, cap_rest))
}

/// Detects `([CLASS]+)` or bare `[CLASS]+` (with `&`/`\0`/`\1` and optional `\U`/`\L`/`\u`/`\l`/`\E`
/// case escapes in replacement) for whole-chunk 256-byte LUT replacement without regex overhead.
fn parse_sed_single_class_cap(
    fast: &FastRegex,
    repl: &[SubstRepl],
    nth: usize,
) -> Option<Box<[bool; 256]>> {
    if fast.icase || nth > 1 {
        return None;
    }
    let bs = fast.raw_pat.as_bytes();
    let (inner, has_group) = if bs.len() >= 3 && bs[0] == b'(' && bs[1] != b'?' && bs[bs.len() - 1] == b')' {
        (&bs[1..bs.len() - 1], true)
    } else {
        (bs, false)
    };
    let max_g = if has_group { 1 } else { 0 };
    if repl.iter().any(|p| matches!(p, SubstRepl::Group(g) if *g > max_g)) {
        return None;
    }
    let pat_str = std::str::from_utf8(inner).ok()?;
    let mut lut = parse_sed_ascii_class_plus(pat_str, false)?;
    lut[b'\n' as usize] = false;
    Some(lut)
}

fn subst_single_class_cap_chunk(
    src: &[u8],
    lut: &[bool; 256],
    repl: &[SubstRepl],
    global: bool,
    dst: &mut Vec<u8>,
) -> bool {
    let mut changed = false;
    let mut write_pos = 0usize;
    let mut i = 0usize;
    let n = src.len();
    while i < n {
        if !lut[src[i] as usize] {
            i += 1;
            continue;
        }
        let ms = i;
        i += 1;
        while i < n && lut[src[i] as usize] {
            i += 1;
        }
        let me = i;
        if !changed {
            dst.clear();
            changed = true;
        }
        dst.extend_from_slice(&src[write_pos..ms]);
        let matched = &src[ms..me];
        let mut state = CaseState::default();
        for part in repl {
            match part {
                SubstRepl::Lit(lit) => {
                    if state.is_plain() {
                        dst.extend_from_slice(lit);
                    } else {
                        push_styled_bytes(lit, &mut state, dst);
                    }
                }
                SubstRepl::Group(0 | 1) => {
                    if state.is_plain() {
                        dst.extend_from_slice(matched);
                    } else {
                        push_styled_bytes(matched, &mut state, dst);
                    }
                }
                SubstRepl::Group(_) => {}
                SubstRepl::Case(c, ascii) => state.apply(*c, *ascii),
            }
        }
        write_pos = me;
        if !global {
            match memchr::memchr(b'\n', &src[me..]) {
                Some(r) => i = me + r + 1,
                None => break,
            }
        }
    }
    if changed {
        dst.extend_from_slice(&src[write_pos..]);
    }
    changed
}

/// Detects `^(CLASS1)D1(CLASS2)D2(CLASS3)(D3)?(.*|\(\.\*\))$?` for 3-column anchored extraction.
fn parse_sed_anchored_three_class_delim_rest(
    fast: &FastRegex,
    repl: &[SubstRepl],
    nth: usize,
) -> Option<(Box<[bool; 256]>, u8, Box<[bool; 256]>, u8, Box<[bool; 256]>, Option<u8>, bool)> {
    if fast.icase || nth > 1 {
        return None;
    }
    let mut bs = fast.raw_pat.as_bytes();
    if bs.first() != Some(&b'^') {
        return None;
    }
    bs = &bs[1..];
    if bs.last() == Some(&b'$') && bs.get(bs.len().wrapping_sub(2)) != Some(&b'\\') {
        bs = &bs[..bs.len() - 1];
    }
    let (cap_rest, bs) = if bs.len() >= 14 && &bs[bs.len() - 4..] == b"(.*)" {
        (true, &bs[..bs.len() - 4])
    } else if bs.len() >= 12 && &bs[bs.len() - 2..] == b".*" {
        (false, &bs[..bs.len() - 2])
    } else {
        return None;
    };
    let max_g = if cap_rest { 4 } else { 3 };
    if repl.iter().any(|p| matches!(p, SubstRepl::Group(g) if *g > max_g)) {
        return None;
    }
    let find_close = |slice: &[u8], start: usize| -> Option<usize> {
        let mut idx = start;
        let mut in_class = false;
        while idx < slice.len() {
            let b = slice[idx];
            if b == b'\\' {
                idx += 2;
                continue;
            }
            if in_class {
                if b == b']' { in_class = false; }
            } else {
                match b {
                    b'[' => {
                        in_class = true;
                        if slice.get(idx + 1) == Some(&b'^') { idx += 1; }
                        if slice.get(idx + 1) == Some(&b']') { idx += 1; }
                    }
                    b'(' => return None,
                    b')' => return Some(idx),
                    _ => {}
                }
            }
            idx += 1;
        }
        None
    };
    let ok_delim = |b: u8| b < 0x80 && b != b'\n' && !b"^$.[]|()*+?{}\\".contains(&b);
    if bs.first() != Some(&b'(') || bs.get(1) == Some(&b'?') { return None; }
    let c1 = find_close(bs, 1)?;
    let d1 = *bs.get(c1 + 1)?;
    if !ok_delim(d1) { return None; }
    if bs.get(c1 + 2) != Some(&b'(') || bs.get(c1 + 3) == Some(&b'?') { return None; }
    let c2 = find_close(bs, c1 + 3)?;
    let d2 = *bs.get(c2 + 1)?;
    if !ok_delim(d2) { return None; }
    if bs.get(c2 + 2) != Some(&b'(') || bs.get(c2 + 3) == Some(&b'?') { return None; }
    let c3 = find_close(bs, c2 + 3)?;
    let tail_delim = if c3 + 1 == bs.len() {
        None
    } else if c3 + 2 == bs.len() {
        let d3 = bs[c3 + 1];
        if !ok_delim(d3) { return None; }
        Some(d3)
    } else {
        return None;
    };
    let mut lut1 = parse_sed_ascii_class_plus(std::str::from_utf8(&bs[1..c1]).ok()?, false)?;
    let mut lut2 = parse_sed_ascii_class_plus(std::str::from_utf8(&bs[c1 + 3..c2]).ok()?, false)?;
    let mut lut3 = parse_sed_ascii_class_plus(std::str::from_utf8(&bs[c2 + 3..c3]).ok()?, false)?;
    lut1[b'\n' as usize] = false;
    lut2[b'\n' as usize] = false;
    lut3[b'\n' as usize] = false;
    if lut1[d1 as usize] || lut2[d1 as usize] || lut2[d2 as usize] || lut3[d2 as usize] {
        return None;
    }
    if let Some(d3) = tail_delim {
        if lut3[d3 as usize] { return None; }
    }
    Some((lut1, d1, lut2, d2, lut3, tail_delim, cap_rest))
}

#[allow(clippy::too_many_arguments)]
fn subst_anchored_three_class_delim_rest_chunk(
    src: &[u8],
    lut1: &[bool; 256],
    d1: u8,
    lut2: &[bool; 256],
    d2: u8,
    lut3: &[bool; 256],
    tail_delim: Option<u8>,
    cap_rest: bool,
    repl: &[SubstRepl],
    dst: &mut Vec<u8>,
) -> bool {
    let plain_repl = !repl.iter().any(|p| matches!(p, SubstRepl::Case(..)));
    let lut1_neg_d1 = is_neg_single_lut(lut1, d1);
    let lut2_neg_d2 = is_neg_single_lut(lut2, d2);
    let lut3_neg_td = tail_delim.is_some_and(|d3| is_neg_single_lut(lut3, d3));
    let mut changed = false;
    let mut ls = 0usize;
    let n = src.len();
    while ls < n {
        let nl_opt = memchr::memchr(b'\n', &src[ls..]);
        let le = nl_opt.map_or(n, |r| ls + r);
        let sb = &src[ls..le];
        let p1_opt = if lut1_neg_d1 {
            memchr::memchr(d1, sb).filter(|&p| p > 0)
        } else {
            let mut p1 = 0usize;
            while p1 < sb.len() && lut1[sb[p1] as usize] { p1 += 1; }
            if p1 > 0 && sb.get(p1) == Some(&d1) { Some(p1) } else { None }
        };
        let matched = if let Some(p1) = p1_opt {
            let p2_opt = if lut2_neg_d2 {
                memchr::memchr(d2, &sb[p1 + 1..]).and_then(|rel| if rel > 0 { Some(p1 + 1 + rel) } else { None })
            } else {
                let mut p2 = p1 + 1;
                while p2 < sb.len() && lut2[sb[p2] as usize] { p2 += 1; }
                if p2 > p1 + 1 && sb.get(p2) == Some(&d2) { Some(p2) } else { None }
            };
            if let Some(p2) = p2_opt {
                let p3_opt = if lut3_neg_td {
                    let d3 = tail_delim.unwrap();
                    memchr::memchr(d3, &sb[p2 + 1..]).and_then(|rel| if rel > 0 { Some(p2 + 1 + rel) } else { None })
                } else {
                    let mut p3 = p2 + 1;
                    while p3 < sb.len() && lut3[sb[p3] as usize] { p3 += 1; }
                    if p3 > p2 + 1 && tail_delim.map_or(true, |d3| sb.get(p3) == Some(&d3)) {
                        Some(p3)
                    } else {
                        None
                    }
                };
                p3_opt.map(|p3| (p1, p2, p3))
            } else {
                None
            }
        } else {
            None
        };
        if let Some((mp1, mp2, end3)) = matched {
            if !changed {
                dst.clear();
                dst.reserve(n);
                dst.extend_from_slice(&src[..ls]);
                changed = true;
            }
            let g1 = &sb[..mp1];
            let g2 = &sb[mp1 + 1..mp2];
            let g3 = &sb[mp2 + 1..end3];
            let g4 = if cap_rest {
                let rest_start = if tail_delim.is_some() { end3 + 1 } else { end3 };
                &sb[rest_start..]
            } else {
                b""
            };
            if plain_repl {
                for part in repl {
                    match part {
                        SubstRepl::Lit(lit) => {
                            if lit.len() == 1 { dst.push(lit[0]); } else { dst.extend_from_slice(lit); }
                        }
                        SubstRepl::Group(0) => dst.extend_from_slice(sb),
                        SubstRepl::Group(1) => dst.extend_from_slice(g1),
                        SubstRepl::Group(2) => dst.extend_from_slice(g2),
                        SubstRepl::Group(3) => dst.extend_from_slice(g3),
                        SubstRepl::Group(4) => dst.extend_from_slice(g4),
                        _ => {}
                    }
                }
            } else {
                let mut state = CaseState::default();
                for part in repl {
                    match part {
                        SubstRepl::Lit(lit) => {
                            if state.is_plain() { dst.extend_from_slice(lit); } else { push_styled_bytes(lit, &mut state, dst); }
                        }
                        SubstRepl::Group(0) => {
                            if state.is_plain() { dst.extend_from_slice(sb); } else { push_styled_bytes(sb, &mut state, dst); }
                        }
                        SubstRepl::Group(1) => {
                            if state.is_plain() { dst.extend_from_slice(g1); } else { push_styled_bytes(g1, &mut state, dst); }
                        }
                        SubstRepl::Group(2) => {
                            if state.is_plain() { dst.extend_from_slice(g2); } else { push_styled_bytes(g2, &mut state, dst); }
                        }
                        SubstRepl::Group(3) => {
                            if state.is_plain() { dst.extend_from_slice(g3); } else { push_styled_bytes(g3, &mut state, dst); }
                        }
                        SubstRepl::Group(4) => {
                            if state.is_plain() { dst.extend_from_slice(g4); } else { push_styled_bytes(g4, &mut state, dst); }
                        }
                        SubstRepl::Group(_) => {}
                        SubstRepl::Case(c, ascii) => state.apply(*c, *ascii),
                    }
                }
            }
            if nl_opt.is_some() { dst.push(b'\n'); }
        } else if changed {
            let line_end_with_nl = if nl_opt.is_some() { le + 1 } else { le };
            dst.extend_from_slice(&src[ls..line_end_with_nl]);
        }
        ls = if nl_opt.is_some() { le + 1 } else { n };
    }
    changed
}

#[allow(clippy::too_many_arguments)]
fn subst_anchored_two_class_delim_rest_chunk(
    src: &[u8],
    lut1: &[bool; 256],
    mid: u8,
    lut2: &[bool; 256],
    tail_delim: Option<u8>,
    cap_rest: bool,
    repl: &[SubstRepl],
    dst: &mut Vec<u8>,
) -> bool {
    let plain_repl = !repl.iter().any(|p| matches!(p, SubstRepl::Case(..)));
    let lut1_neg_mid = is_neg_single_lut(lut1, mid);
    let lut2_neg_td = tail_delim.is_some_and(|d2| is_neg_single_lut(lut2, d2));
    let mut changed = false;
    let mut ls = 0usize;
    let n = src.len();
    while ls < n {
        let nl_opt = memchr::memchr(b'\n', &src[ls..]);
        let le = nl_opt.map_or(n, |r| ls + r);
        let sb = &src[ls..le];
        let p_opt = if lut1_neg_mid {
            memchr::memchr(mid, sb).filter(|&p| p > 0)
        } else {
            let mut p = 0usize;
            while p < sb.len() && lut1[sb[p] as usize] {
                p += 1;
            }
            if p > 0 && sb.get(p) == Some(&mid) { Some(p) } else { None }
        };
        let matched = if let Some(p) = p_opt {
            if lut2_neg_td {
                let d2 = tail_delim.unwrap();
                memchr::memchr(d2, &sb[p + 1..])
                    .and_then(|rel| if rel > 0 { Some((p, p + 1 + rel)) } else { None })
            } else {
                let mut q = p + 1;
                while q < sb.len() && lut2[sb[q] as usize] {
                    q += 1;
                }
                if q > p + 1 && tail_delim.map_or(true, |d2| sb.get(q) == Some(&d2)) {
                    Some((p, q))
                } else {
                    None
                }
            }
        } else {
            None
        };
        if let Some((mp, end2)) = matched {
            if !changed {
                dst.clear();
                dst.reserve(n);
                dst.extend_from_slice(&src[..ls]);
                changed = true;
            }
            let g1 = &sb[..mp];
            let g2 = &sb[mp + 1..end2];
            let g3 = if cap_rest {
                let rest_start = if tail_delim.is_some() { end2 + 1 } else { end2 };
                &sb[rest_start..]
            } else {
                b""
            };
            if plain_repl {
                for part in repl {
                    match part {
                        SubstRepl::Lit(lit) => {
                            if lit.len() == 1 { dst.push(lit[0]); } else { dst.extend_from_slice(lit); }
                        }
                        SubstRepl::Group(0) => dst.extend_from_slice(sb),
                        SubstRepl::Group(1) => dst.extend_from_slice(g1),
                        SubstRepl::Group(2) => dst.extend_from_slice(g2),
                        SubstRepl::Group(3) => dst.extend_from_slice(g3),
                        _ => {}
                    }
                }
            } else {
                let mut state = CaseState::default();
                for part in repl {
                    match part {
                        SubstRepl::Lit(lit) => {
                            if state.is_plain() {
                                dst.extend_from_slice(lit);
                            } else {
                                push_styled_bytes(lit, &mut state, dst);
                            }
                        }
                        SubstRepl::Group(0) => {
                            if state.is_plain() {
                                dst.extend_from_slice(sb);
                            } else {
                                push_styled_bytes(sb, &mut state, dst);
                            }
                        }
                        SubstRepl::Group(1) => {
                            if state.is_plain() {
                                dst.extend_from_slice(g1);
                            } else {
                                push_styled_bytes(g1, &mut state, dst);
                            }
                        }
                        SubstRepl::Group(2) => {
                            if state.is_plain() {
                                dst.extend_from_slice(g2);
                            } else {
                                push_styled_bytes(g2, &mut state, dst);
                            }
                        }
                        SubstRepl::Group(3) => {
                            if state.is_plain() {
                                dst.extend_from_slice(g3);
                            } else {
                                push_styled_bytes(g3, &mut state, dst);
                            }
                        }
                        SubstRepl::Group(_) => {}
                        SubstRepl::Case(c, ascii) => state.apply(*c, *ascii),
                    }
                }
            }
            if nl_opt.is_some() {
                dst.push(b'\n');
            }
        } else if changed {
            let line_end_with_nl = if nl_opt.is_some() { le + 1 } else { le };
            dst.extend_from_slice(&src[ls..line_end_with_nl]);
        }
        ls = if nl_opt.is_some() { le + 1 } else { n };
    }
    changed
}

#[inline]
fn push_repl_two_delim_known(
    parts: &[SubstRepl],
    sb: &[u8],
    ms: usize,
    mp: usize,
    me: usize,
    dst: &mut Vec<u8>,
) {
    let g1 = &sb[ms..mp];
    let g2 = &sb[mp + 1..me];
    let mut state = CaseState::default();
    for p in parts {
        match p {
            SubstRepl::Lit(lit) => {
                if state.is_plain() {
                    dst.extend_from_slice(lit);
                } else {
                    push_styled_bytes(lit, &mut state, dst);
                }
            }
            SubstRepl::Group(0) => {
                if state.is_plain() {
                    dst.extend_from_slice(&sb[ms..me]);
                } else {
                    push_styled_bytes(&sb[ms..me], &mut state, dst);
                }
            }
            SubstRepl::Group(1) => {
                if state.is_plain() {
                    dst.extend_from_slice(g1);
                } else {
                    push_styled_bytes(g1, &mut state, dst);
                }
            }
            SubstRepl::Group(2) => {
                if state.is_plain() {
                    dst.extend_from_slice(g2);
                } else {
                    push_styled_bytes(g2, &mut state, dst);
                }
            }
            SubstRepl::Group(_) => {}
            SubstRepl::Case(c, ascii) => state.apply(*c, *ascii),
        }
    }
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn subst_two_class_delim_cap_chunk(
    src: &[u8],
    lut1: &[bool; 256],
    mid: u8,
    lut2: &[bool; 256],
    repl: &[SubstRepl],
    global: bool,
    dst: &mut Vec<u8>,
) -> bool {
    let n = src.len();
    let mut changed = false;
    let mut min_start = 0usize;

    // Fast same-length in-place patch paths for `\2<sep>\1` and `\1<sep>\2` (1-byte sep):
    // copies the entire 256 KiB chunk once via SIMD memcpy on first hit and only patches matched spans.
    enum TwoCapSameLen {
        SwapByte(u8),
        KeepByte(u8),
    }
    let same_len_mode = match repl {
        [SubstRepl::Group(2), SubstRepl::Lit(sep), SubstRepl::Group(1)] if sep.len() == 1 => {
            Some(TwoCapSameLen::SwapByte(sep[0]))
        }
        [SubstRepl::Group(1), SubstRepl::Lit(sep), SubstRepl::Group(2)] if sep.len() == 1 => {
            Some(TwoCapSameLen::KeepByte(sep[0]))
        }
        _ => None,
    };

    if let Some(sl_mode) = same_len_mode {
        match sl_mode {
            TwoCapSameLen::SwapByte(sep) => {
                if global {
                    for mp in memchr::memchr_iter(mid, src) {
                        if mp <= min_start || mp + 1 >= n || !lut1[src[mp - 1] as usize] || !lut2[src[mp + 1] as usize] {
                            continue;
                        }
                        let mut ms = mp - 1;
                        while ms > min_start && lut1[src[ms - 1] as usize] {
                            ms -= 1;
                        }
                        let mut me = mp + 2;
                        while me < n && lut2[src[me] as usize] {
                            me += 1;
                        }
                        if !changed {
                            dst.clear();
                            dst.extend_from_slice(src);
                            changed = true;
                        }
                        let g2_len = me - (mp + 1);
                        dst[ms..ms + g2_len].copy_from_slice(&src[mp + 1..me]);
                        dst[ms + g2_len] = sep;
                        dst[ms + g2_len + 1..me].copy_from_slice(&src[ms..mp]);
                        min_start = me;
                    }
                } else {
                    let mut search_pos = 0usize;
                    while search_pos < n {
                        let Some(rel) = memchr::memchr(mid, &src[search_pos..]) else { break };
                        let mp = search_pos + rel;
                        if mp <= min_start || mp + 1 >= n || !lut1[src[mp - 1] as usize] || !lut2[src[mp + 1] as usize] {
                            search_pos = mp + 1;
                            continue;
                        }
                        let mut ms = mp - 1;
                        while ms > min_start && lut1[src[ms - 1] as usize] {
                            ms -= 1;
                        }
                        let mut me = mp + 2;
                        while me < n && lut2[src[me] as usize] {
                            me += 1;
                        }
                        if !changed {
                            dst.clear();
                            dst.extend_from_slice(src);
                            changed = true;
                        }
                        let g2_len = me - (mp + 1);
                        dst[ms..ms + g2_len].copy_from_slice(&src[mp + 1..me]);
                        dst[ms + g2_len] = sep;
                        dst[ms + g2_len + 1..me].copy_from_slice(&src[ms..mp]);
                        match memchr::memchr(b'\n', &src[me..]) {
                            Some(r) => {
                                let nl_next = me + r + 1;
                                min_start = nl_next;
                                search_pos = nl_next;
                            }
                            None => break,
                        }
                    }
                }
            }
            TwoCapSameLen::KeepByte(sep) => {
                if global {
                    for mp in memchr::memchr_iter(mid, src) {
                        if mp <= min_start || mp + 1 >= n || !lut1[src[mp - 1] as usize] || !lut2[src[mp + 1] as usize] {
                            continue;
                        }
                        let mut me = mp + 2;
                        while me < n && lut2[src[me] as usize] {
                            me += 1;
                        }
                        if !changed {
                            dst.clear();
                            dst.extend_from_slice(src);
                            changed = true;
                        }
                        dst[mp] = sep;
                        min_start = me;
                    }
                } else {
                    let mut search_pos = 0usize;
                    while search_pos < n {
                        let Some(rel) = memchr::memchr(mid, &src[search_pos..]) else { break };
                        let mp = search_pos + rel;
                        if mp <= min_start || mp + 1 >= n || !lut1[src[mp - 1] as usize] || !lut2[src[mp + 1] as usize] {
                            search_pos = mp + 1;
                            continue;
                        }
                        let mut me = mp + 2;
                        while me < n && lut2[src[me] as usize] {
                            me += 1;
                        }
                        if !changed {
                            dst.clear();
                            dst.extend_from_slice(src);
                            changed = true;
                        }
                        dst[mp] = sep;
                        match memchr::memchr(b'\n', &src[me..]) {
                            Some(r) => {
                                let nl_next = me + r + 1;
                                min_start = nl_next;
                                search_pos = nl_next;
                            }
                            None => break,
                        }
                    }
                }
            }
        }
        return changed;
    }

    let plain_repl = !repl.iter().any(|p| matches!(p, SubstRepl::Case(..)));
    let mut write_pos = 0usize;
    let emit_match = |ms: usize, mp: usize, me: usize, dst: &mut Vec<u8>, changed: &mut bool, write_pos: &mut usize| {
        if !*changed {
            dst.clear();
            dst.reserve(n);
            *changed = true;
        }
        dst.extend_from_slice(&src[*write_pos..ms]);
        if plain_repl {
            let g1 = &src[ms..mp];
            let g2 = &src[mp + 1..me];
            for p in repl {
                match p {
                    SubstRepl::Lit(lit) => {
                        if lit.len() == 1 { dst.push(lit[0]); } else { dst.extend_from_slice(lit); }
                    }
                    SubstRepl::Group(0) => dst.extend_from_slice(&src[ms..me]),
                    SubstRepl::Group(1) => dst.extend_from_slice(g1),
                    SubstRepl::Group(2) => dst.extend_from_slice(g2),
                    _ => {}
                }
            }
        } else {
            push_repl_two_delim_known(repl, src, ms, mp, me, dst);
        }
        *write_pos = me;
    };

    if global {
        for mp in memchr::memchr_iter(mid, src) {
            if mp <= min_start || mp + 1 >= n || !lut1[src[mp - 1] as usize] || !lut2[src[mp + 1] as usize] {
                continue;
            }
            let mut ms = mp - 1;
            while ms > min_start && lut1[src[ms - 1] as usize] {
                ms -= 1;
            }
            let mut me = mp + 2;
            while me < n && lut2[src[me] as usize] {
                me += 1;
            }
            emit_match(ms, mp, me, dst, &mut changed, &mut write_pos);
            min_start = me;
        }
    } else {
        let mut search_pos = 0usize;
        while search_pos < n {
            let Some(rel) = memchr::memchr(mid, &src[search_pos..]) else { break };
            let mp = search_pos + rel;
            if mp <= min_start || mp + 1 >= n || !lut1[src[mp - 1] as usize] || !lut2[src[mp + 1] as usize] {
                search_pos = mp + 1;
                continue;
            }
            let mut ms = mp - 1;
            while ms > min_start && lut1[src[ms - 1] as usize] {
                ms -= 1;
            }
            let mut me = mp + 2;
            while me < n && lut2[src[me] as usize] {
                me += 1;
            }
            emit_match(ms, mp, me, dst, &mut changed, &mut write_pos);
            match memchr::memchr(b'\n', &src[me..]) {
                Some(r) => {
                    let nl_next = me + r + 1;
                    min_start = nl_next;
                    search_pos = nl_next;
                }
                None => break,
            }
        }
    }
    if changed {
        dst.extend_from_slice(&src[write_pos..]);
    }
    changed
}

/// Matches `(CLASS1)D1(CLASS2)D2(CLASS3)` where each `CLASS` is an ASCII `[...]+` / `[^...]+` /
/// `\d+` class accepted by `parse_sed_ascii_class_plus`, `D1`/`D2` are single plain ASCII
/// delimiter bytes with `!lut1[D1]` and `!lut2[D2]` (guaranteeing exact greedy leftmost-first
/// matching without regex engine overhead).
fn parse_sed_three_class_delim_cap(
    fast: &FastRegex,
    repl: &[SubstRepl],
) -> Option<(Box<[bool; 256]>, u8, Box<[bool; 256]>, u8, Box<[bool; 256]>)> {
    if fast.icase || repl.iter().any(|p| matches!(p, SubstRepl::Group(g) if *g > 3)) {
        return None;
    }
    let bs = fast.raw_pat.as_bytes();
    let scan_group = |open: usize| -> Option<usize> {
        if bs.get(open) != Some(&b'(') || bs.get(open + 1) == Some(&b'?') {
            return None;
        }
        let mut i = open + 1;
        let mut in_class = false;
        while i < bs.len() {
            let b = bs[i];
            if b == b'\\' {
                i += 2;
                continue;
            }
            if in_class {
                if b == b']' { in_class = false; }
            } else {
                match b {
                    b'[' => {
                        in_class = true;
                        if bs.get(i + 1) == Some(&b'^') { i += 1; }
                        if bs.get(i + 1) == Some(&b']') { i += 1; }
                    }
                    b'(' => return None,
                    b')' => return Some(i),
                    _ => {}
                }
            }
            i += 1;
        }
        None
    };
    let close1 = scan_group(0)?;
    let &d1 = bs.get(close1 + 1)?;
    if d1 >= 0x80 || d1 == b'\n' || b"^$.[]|()*+?{}\\".contains(&d1) {
        return None;
    }
    let close2 = scan_group(close1 + 2)?;
    let &d2 = bs.get(close2 + 1)?;
    if d2 >= 0x80 || d2 == b'\n' || b"^$.[]|()*+?{}\\".contains(&d2) {
        return None;
    }
    let close3 = scan_group(close2 + 2)?;
    if close3 + 1 != bs.len() {
        return None;
    }
    let g1_str = std::str::from_utf8(&bs[1..close1]).ok()?;
    let g2_str = std::str::from_utf8(&bs[close1 + 3..close2]).ok()?;
    let g3_str = std::str::from_utf8(&bs[close2 + 3..close3]).ok()?;
    let mut lut1 = parse_sed_ascii_class_plus(g1_str, false)?;
    let mut lut2 = parse_sed_ascii_class_plus(g2_str, false)?;
    let mut lut3 = parse_sed_ascii_class_plus(g3_str, false)?;
    lut1[b'\n' as usize] = false;
    lut2[b'\n' as usize] = false;
    lut3[b'\n' as usize] = false;
    if lut1[d1 as usize] || lut2[d2 as usize] {
        return None;
    }
    Some((lut1, d1, lut2, d2, lut3))
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn push_repl_three_delim_known(
    parts: &[SubstRepl],
    sb: &[u8],
    ms: usize,
    mp1: usize,
    mp2: usize,
    me: usize,
    dst: &mut Vec<u8>,
) {
    let g1 = &sb[ms..mp1];
    let g2 = &sb[mp1 + 1..mp2];
    let g3 = &sb[mp2 + 1..me];
    let mut state = CaseState::default();
    for p in parts {
        match p {
            SubstRepl::Lit(lit) => {
                if state.is_plain() { dst.extend_from_slice(lit); } else { push_styled_bytes(lit, &mut state, dst); }
            }
            SubstRepl::Group(0) => {
                if state.is_plain() { dst.extend_from_slice(&sb[ms..me]); } else { push_styled_bytes(&sb[ms..me], &mut state, dst); }
            }
            SubstRepl::Group(1) => {
                if state.is_plain() { dst.extend_from_slice(g1); } else { push_styled_bytes(g1, &mut state, dst); }
            }
            SubstRepl::Group(2) => {
                if state.is_plain() { dst.extend_from_slice(g2); } else { push_styled_bytes(g2, &mut state, dst); }
            }
            SubstRepl::Group(3) => {
                if state.is_plain() { dst.extend_from_slice(g3); } else { push_styled_bytes(g3, &mut state, dst); }
            }
            SubstRepl::Group(_) => {}
            SubstRepl::Case(c, ascii) => state.apply(*c, *ascii),
        }
    }
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn subst_three_class_delim_cap_chunk(
    src: &[u8],
    lut1: &[bool; 256],
    d1: u8,
    lut2: &[bool; 256],
    d2: u8,
    lut3: &[bool; 256],
    repl: &[SubstRepl],
    global: bool,
    dst: &mut Vec<u8>,
) -> bool {
    let plain_repl = !repl.iter().any(|p| matches!(p, SubstRepl::Case(..)));
    let mut changed = false;
    let mut write_pos = 0usize;
    let mut min_start = 0usize;
    let n = src.len();
    let emit_match = |ms: usize, mp1: usize, mp2: usize, me: usize, dst: &mut Vec<u8>, changed: &mut bool, write_pos: &mut usize| {
        if !*changed {
            dst.clear();
            dst.reserve(n);
            *changed = true;
        }
        dst.extend_from_slice(&src[*write_pos..ms]);
        if plain_repl {
            let g1 = &src[ms..mp1];
            let g2 = &src[mp1 + 1..mp2];
            let g3 = &src[mp2 + 1..me];
            for p in repl {
                match p {
                    SubstRepl::Lit(lit) => {
                        if lit.len() == 1 { dst.push(lit[0]); } else { dst.extend_from_slice(lit); }
                    }
                    SubstRepl::Group(0) => dst.extend_from_slice(&src[ms..me]),
                    SubstRepl::Group(1) => dst.extend_from_slice(g1),
                    SubstRepl::Group(2) => dst.extend_from_slice(g2),
                    SubstRepl::Group(3) => dst.extend_from_slice(g3),
                    _ => {}
                }
            }
        } else {
            push_repl_three_delim_known(repl, src, ms, mp1, mp2, me, dst);
        }
        *write_pos = me;
    };
    if global {
        for mp1 in memchr::memchr_iter(d1, src) {
            if mp1 <= min_start || mp1 + 3 >= n || !lut1[src[mp1 - 1] as usize] || !lut2[src[mp1 + 1] as usize] {
                continue;
            }
            let mut mp2 = mp1 + 2;
            while mp2 < n && lut2[src[mp2] as usize] {
                mp2 += 1;
            }
            if mp2 + 1 >= n || src[mp2] != d2 || !lut3[src[mp2 + 1] as usize] {
                continue;
            }
            let mut ms = mp1 - 1;
            while ms > min_start && lut1[src[ms - 1] as usize] {
                ms -= 1;
            }
            let mut me = mp2 + 2;
            while me < n && lut3[src[me] as usize] {
                me += 1;
            }
            emit_match(ms, mp1, mp2, me, dst, &mut changed, &mut write_pos);
            min_start = me;
        }
    } else {
        let mut search_pos = 0usize;
        while search_pos < n {
            let Some(rel) = memchr::memchr(d1, &src[search_pos..]) else { break };
            let mp1 = search_pos + rel;
            if mp1 <= min_start || mp1 + 3 >= n || !lut1[src[mp1 - 1] as usize] || !lut2[src[mp1 + 1] as usize] {
                search_pos = mp1 + 1;
                continue;
            }
            let mut mp2 = mp1 + 2;
            while mp2 < n && lut2[src[mp2] as usize] {
                mp2 += 1;
            }
            if mp2 + 1 >= n || src[mp2] != d2 || !lut3[src[mp2 + 1] as usize] {
                search_pos = mp1 + 1;
                continue;
            }
            let mut ms = mp1 - 1;
            while ms > min_start && lut1[src[ms - 1] as usize] {
                ms -= 1;
            }
            let mut me = mp2 + 2;
            while me < n && lut3[src[me] as usize] {
                me += 1;
            }
            emit_match(ms, mp1, mp2, me, dst, &mut changed, &mut write_pos);
            match memchr::memchr(b'\n', &src[me..]) {
                Some(r) => {
                    let nl_next = me + r + 1;
                    min_start = nl_next;
                    search_pos = nl_next;
                }
                None => break,
            }
        }
    }
    if changed {
        dst.extend_from_slice(&src[write_pos..]);
    }
    changed
}

#[inline]
fn push_repl_two_delim_cap(
    parts: &[SubstRepl],
    sb: &[u8],
    ms: usize,
    me: usize,
    pre: usize,
    mid: u8,
    suf: usize,
    dst: &mut Vec<u8>,
) {
    let inner = &sb[ms + pre..me - suf];
    let split = memchr::memchr(mid, inner).unwrap_or(inner.len());
    let g1 = &inner[..split];
    let g2 = if split < inner.len() { &inner[split + 1..] } else { b"" };
    let mut state = CaseState::default();
    for p in parts {
        match p {
            SubstRepl::Lit(lit) => {
                if state.is_plain() {
                    dst.extend_from_slice(lit);
                } else {
                    push_styled_bytes(lit, &mut state, dst);
                }
            }
            SubstRepl::Group(0) => {
                if state.is_plain() {
                    dst.extend_from_slice(&sb[ms..me]);
                } else {
                    push_styled_bytes(&sb[ms..me], &mut state, dst);
                }
            }
            SubstRepl::Group(1) => {
                if state.is_plain() {
                    dst.extend_from_slice(g1);
                } else {
                    push_styled_bytes(g1, &mut state, dst);
                }
            }
            SubstRepl::Group(2) => {
                if state.is_plain() {
                    dst.extend_from_slice(g2);
                } else {
                    push_styled_bytes(g2, &mut state, dst);
                }
            }
            SubstRepl::Group(_) => {}
            SubstRepl::Case(c, ascii) => state.apply(*c, *ascii),
        }
    }
}

#[inline]
fn push_repl_fixed_cap(parts: &[SubstRepl], sb: &[u8], ms: usize, me: usize, pre: usize, suf: usize, dst: &mut Vec<u8>) {
    let mut state = CaseState::default();
    for p in parts {
        match p {
            SubstRepl::Lit(lit) => {
                if state.is_plain() {
                    dst.extend_from_slice(lit);
                } else {
                    push_styled_bytes(lit, &mut state, dst);
                }
            }
            SubstRepl::Group(0) => {
                if state.is_plain() {
                    dst.extend_from_slice(&sb[ms..me]);
                } else {
                    push_styled_bytes(&sb[ms..me], &mut state, dst);
                }
            }
            SubstRepl::Group(1) => {
                let slice = &sb[ms + pre..me - suf];
                if state.is_plain() {
                    dst.extend_from_slice(slice);
                } else {
                    push_styled_bytes(slice, &mut state, dst);
                }
            }
            SubstRepl::Group(_) => {}
            SubstRepl::Case(c, ascii) => state.apply(*c, *ascii),
        }
    }
}

/// True when `fast` can safely be searched across a whole 256 KiB multi-line chunk without
/// changing match positions vs per-line execution (cannot match empty or `\n`, has no `.`,
/// no anchors, no negated or POSIX classes, no control bytes `< 0x20`, no inline flags, and
/// only explicitly newline-free escapes).
fn is_re_chunk_safe(fast: &FastRegex) -> bool {
    if fast.raw_pat.is_empty() || fast.utf8.is_match(b"") || fast.utf8.is_match(b"\n") {
        return false;
    }
    let bs = fast.raw_pat.as_bytes();
    let mut i = 0;
    while i < bs.len() {
        let b = bs[i];
        if b < 0x20 || matches!(b, b'^' | b'$' | b'.') {
            return false;
        }
        if (b == b'(' && bs.get(i + 1) == Some(&b'?')) || (b == b'[' && bs.get(i + 1) == Some(&b':')) {
            return false;
        }
        if b == b'\\' {
            i += 1;
            let Some(&next) = bs.get(i) else { return false };
            if !matches!(
                next,
                b'd' | b'w' | b'S' | b'\\' | b'.' | b'+' | b'*' | b'?' | b'(' | b')'
                    | b'[' | b']' | b'{' | b'}' | b'|' | b'^' | b'$' | b'/' | b'-'
                    | b',' | b'=' | b':' | b'_'
            ) {
                return false;
            }
        }
        i += 1;
    }
    true
}

/// Fast 256 KiB chunked streaming path for single unconditional `y/src/dst/`
/// (both ASCII in-place LUT and self-synchronizing UTF-8 lead-byte scan).
#[allow(clippy::too_many_arguments)]
fn try_fast_trans(
    cmds: &[Cmd],
    quiet: bool,
    sep: u8,
    files: &[Option<PathBuf>],
    stdin: Option<File>,
    out: &mut dyn Write,
    io: &Io,
    abort_on_read_err: bool,
) -> Option<Result<i32, String>> {
    if sep != b'\n' || quiet || cmds.len() != 1 {
        return None;
    }
    let c = &cmds[0];
    if c.addr.start.is_some() || c.addr.negate {
        return None;
    }
    let tm = match &c.action {
        Action::Trans(tm) => tm,
        _ => return None,
    };
    if let Some(lut) = tm.byte_lut {
        if lut[b'\n' as usize] != b'\n' {
            return None;
        }
        let mut stdin = stdin;
        let mut buf = vec![0u8; 256 * 1024];
        let mut had_read_err = false;
        let mut unterminated_out = false;
        for entry in files {
            let mut raw_rd: File = match entry {
                None => match stdin.take() {
                    Some(f) => f,
                    None => continue,
                },
                Some(p) => match sed_open_file(p) {
                    Ok(f) => f,
                    Err((true, msg)) => {
                        let _ = out.flush();
                        return Some(Err(msg));
                    }
                    Err((false, msg)) => {
                        if abort_on_read_err {
                            return Some(Err(msg));
                        }
                        io.errf(format_args!("sed: {}\n", msg));
                        had_read_err = true;
                        continue;
                    }
                },
            };
            let mut last_byte: Option<u8> = None;
            loop {
                let n = match raw_rd.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => return Some(Err(sed_read_error(e))),
                };
                if unterminated_out {
                    if let Err(e) = out.write_all(b"\n") {
                        return Some(Err(sed_write_error(e)));
                    }
                    unterminated_out = false;
                }
                // File boundaries depend on the input delimiter, even when y produces LF.
                last_byte = Some(buf[n - 1]);
                for b in &mut buf[..n] {
                    *b = lut[*b as usize];
                }
                if let Err(e) = out.write_all(&buf[..n]) {
                    return Some(Err(sed_write_error(e)));
                }
            }
            if last_byte.is_some_and(|b| b != b'\n') {
                unterminated_out = true;
            }
        }
        return Some(match out.flush() {
            Ok(()) => Ok(if had_read_err { 2 } else { 0 }),
            Err(e) if is_broken_pipe(&e) => Ok(141),
            Err(e) => Err(sed_write_error(e)),
        });
    }
    // UTF-8 chunked `y///`: UTF-8 is self-synchronizing (lead bytes never appear as continuation
    // bytes), so filtering with `lead_hit[256]` skips non-matching bytes at full memory bandwidth.
    if tm.pairs.iter().any(|&(f, _)| f == '\n') {
        return None;
    }
    let mut lead_hit = [false; 256];
    let mut rules: Vec<([u8; 4], u8, [u8; 4], u8)> = Vec::with_capacity(tm.pairs.len());
    for &(fc, tc) in &tm.pairs {
        let mut fb = [0u8; 4];
        let fl = fc.encode_utf8(&mut fb).len() as u8;
        if rules.iter().any(|&(sb, sl, _, _)| sl == fl && sb[..sl as usize] == fb[..fl as usize]) {
            continue;
        }
        let mut tb = [0u8; 4];
        let tl = tc.encode_utf8(&mut tb).len() as u8;
        lead_hit[fb[0] as usize] = true;
        rules.push((fb, fl, tb, tl));
    }
    let mut stdin = stdin;
    let mut buf = vec![0u8; 256 * 1024];
    let mut out_chunk: Vec<u8> = Vec::with_capacity(256 * 1024 + 4096);
    let mut had_read_err = false;
    let mut unterminated_out = false;
    for entry in files {
        let mut raw_rd: File = match entry {
            None => match stdin.take() {
                Some(f) => f,
                None => continue,
            },
            Some(p) => match sed_open_file(p) {
                Ok(f) => f,
                Err((true, msg)) => {
                    let _ = out.flush();
                    return Some(Err(msg));
                }
                Err((false, msg)) => {
                    if abort_on_read_err {
                        return Some(Err(msg));
                    }
                    io.errf(format_args!("sed: {}\n", msg));
                    had_read_err = true;
                    continue;
                }
            },
        };
        let mut valid = 0usize;
        let mut eof = false;
        let mut last_byte: Option<u8> = None;
        while !eof || valid > 0 {
            while !eof && valid < buf.len() {
                match raw_rd.read(&mut buf[valid..]) {
                    Ok(0) => eof = true,
                    Ok(n) => valid += n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => return Some(Err(sed_read_error(e))),
                }
            }
            if valid == 0 {
                break;
            }
            let cut = if eof {
                valid
            } else if let Some(nl) = memchr::memrchr(b'\n', &buf[..valid]) {
                nl + 1
            } else {
                // Keep up to 3 trailing bytes in case a multibyte UTF-8 sequence straddles the chunk.
                let mut c = valid.saturating_sub(3);
                while c > 0 && (buf[c] & 0xC0) == 0x80 {
                    c -= 1;
                }
                if c == 0 { valid } else { c }
            };
            if unterminated_out {
                if let Err(e) = out.write_all(b"\n") {
                    return Some(Err(sed_write_error(e)));
                }
                unterminated_out = false;
            }
            let chunk = &buf[..cut];
            out_chunk.clear();
            let mut copy_from = 0usize;
            let mut i = 0usize;
            while i < chunk.len() {
                let b = chunk[i];
                if !lead_hit[b as usize] {
                    i += 1;
                    continue;
                }
                let mut matched = false;
                for &(ref sb, sl, ref tb, tl) in &rules {
                    let sl = sl as usize;
                    if sb[0] == b && i + sl <= chunk.len() && chunk[i..i + sl] == sb[..sl] {
                        out_chunk.extend_from_slice(&chunk[copy_from..i]);
                        out_chunk.extend_from_slice(&tb[..tl as usize]);
                        i += sl;
                        copy_from = i;
                        matched = true;
                        break;
                    }
                }
                if !matched {
                    i += 1;
                }
            }
            let wr = if copy_from == 0 {
                out.write_all(chunk)
            } else {
                out_chunk.extend_from_slice(&chunk[copy_from..]);
                out.write_all(&out_chunk)
            };
            if let Err(e) = wr {
                return Some(Err(sed_write_error(e)));
            }
            if !chunk.is_empty() {
                last_byte = Some(chunk[chunk.len() - 1]);
            }
            if cut < valid {
                buf.copy_within(cut..valid, 0);
            }
            valid -= cut;
        }
        if last_byte.is_some_and(|b| b != b'\n') {
            unterminated_out = true;
        }
    }
    Some(match out.flush() {
        Ok(()) => Ok(if had_read_err { 2 } else { 0 }),
        Err(e) if is_broken_pipe(&e) => Ok(141),
        Err(e) => Err(sed_write_error(e)),
    })
}

/// Parse a simple ASCII `[...]+` / `[^...]+` ERE/BRE class (e.g. `[0-9]+`, `[a-zA-Z0-9_]+`, `[^,]+`)
/// into a 256-byte LUT for regex-free chunked `sed` substitution.
fn parse_sed_ascii_class_plus(pat: &str, icase: bool) -> Option<Box<[bool; 256]>> {
    let bs = pat.as_bytes();
    if bs.len() < 4 || bs[0] != b'[' || bs[bs.len() - 2] != b']' || bs[bs.len() - 1] != b'+' {
        return None;
    }
    let mut body = &bs[1..bs.len() - 2];
    let neg = if body.first() == Some(&b'^') {
        body = &body[1..];
        true
    } else {
        false
    };
    if body.is_empty() || body.windows(2).any(|w| w == b"[:") || body.iter().any(|&b| b >= 0x80) {
        return None;
    }
    let mut atoms: Vec<(u8, bool)> = Vec::with_capacity(body.len());
    let mut i = 0usize;
    while i < body.len() {
        let b = body[i];
        if b == b']' {
            return None;
        }
        if b == b'\\' {
            i += 1;
            let &esc = body.get(i)?;
            let mapped = match esc {
                b't' => b'\t',
                b'n' => b'\n',
                b'r' => b'\r',
                b'\\' | b'-' | b']' | b'[' | b'^' | b'/' => esc,
                _ => return None,
            };
            atoms.push((mapped, true));
            i += 1;
        } else {
            atoms.push((b, false));
            i += 1;
        }
    }
    let mut lut = Box::new([neg; 256]);
    let fill = !neg;
    let mut k = 0usize;
    while k < atoms.len() {
        if k + 2 < atoms.len() && atoms[k + 1] == (b'-', false) {
            let lo = atoms[k].0;
            let hi = atoms[k + 2].0;
            if lo > hi {
                return None;
            }
            for b in lo..=hi {
                lut[b as usize] = fill;
                if icase && b.is_ascii_alphabetic() {
                    lut[b.to_ascii_lowercase() as usize] = fill;
                    lut[b.to_ascii_uppercase() as usize] = fill;
                }
            }
            k += 3;
        } else {
            let b = atoms[k].0;
            lut[b as usize] = fill;
            if icase && b.is_ascii_alphabetic() {
                lut[b.to_ascii_lowercase() as usize] = fill;
                lut[b.to_ascii_uppercase() as usize] = fill;
            }
            k += 1;
        }
    }
    Some(lut)
}

/// Fast byte-safe streaming path for simple `sed [-E] [-n] 's/.../.../[g][N][p]'` scripts
/// and single regex-addressed `/addr/s/pat/rep/[g]`.
#[allow(clippy::too_many_arguments)]
fn try_fast_subst(
    cmds: &[Cmd],
    quiet: bool,
    sep: u8,
    files: &[Option<PathBuf>],
    stdin: Option<File>,
    out: &mut dyn Write,
    io: &Io,
    abort_on_read_err: bool,
) -> Option<Result<i32, String>> {
    if sep != b'\n' || cmds.is_empty() {
        return None;
    }

    // Fast chunked path for single regex-addressed `/addr/s/pat/rep/[g]` (with optional `!`).
    if cmds.len() == 1 && !quiet && cmds[0].addr.end.is_none() {
        if let (
            Some(Addr::Regex(Some(SedRegex::Fast(addr_fast)))),
            Action::Subst(sc),
        ) = (&cmds[0].addr.start, &cmds[0].action)
        {
            if !sc.print && !sc.exec && sc.wfile.is_none() && sc.nth <= 1 {
                if let (Some(SedRegex::Fast(subst_fast)), Some(rep)) = (&sc.re, sc.simple_repl.as_deref()) {
                    if !subst_fast.has_posix_alts() {
                    let addr_lit = if is_plain_lit_pat(addr_fast) {
                        Some(memchr::memmem::Finder::new(addr_fast.raw_pat.as_bytes()))
                    } else {
                        None
                    };
                    let subst_lit = if is_plain_lit_pat(subst_fast) {
                        Some((memchr::memmem::Finder::new(subst_fast.raw_pat.as_bytes()), subst_fast.raw_pat.as_bytes()))
                    } else {
                        None
                    };
                    let negate = cmds[0].addr.negate;
                    let mut stdin = stdin;
                    let mut line_buf = vec![0u8; 256 * 1024];
                    let mut scratch = Vec::with_capacity(256 * 1024);
                    let mut had_read_err = false;
                    let mut unterminated_out = false;
                    let apply_line = |line: &[u8], dst: &mut Vec<u8>| {
                        let hit = if let Some(ref af) = addr_lit {
                            af.find(line).is_some()
                        } else {
                            let re = &addr_fast.utf8;
                            re.is_match(line)
                        };
                        if hit == negate {
                            dst.extend_from_slice(line);
                            return;
                        }
                        if let Some((ref sf, pat_b)) = subst_lit {
                            if sc.global {
                                let mut last = 0usize;
                                for pos in sf.find_iter(line) {
                                    dst.extend_from_slice(&line[last..pos]);
                                    dst.extend_from_slice(rep);
                                    last = pos + pat_b.len();
                                }
                                dst.extend_from_slice(&line[last..]);
                            } else if let Some(pos) = sf.find(line) {
                                dst.extend_from_slice(&line[..pos]);
                                dst.extend_from_slice(rep);
                                dst.extend_from_slice(&line[pos + pat_b.len()..]);
                            } else {
                                dst.extend_from_slice(line);
                            }
                            return;
                        }
                        let re = &subst_fast.utf8;
                        let Some(first_m) = re.find(line) else {
                            dst.extend_from_slice(line);
                            return;
                        };
                        let mut m = first_m;
                        let mut write_pos = 0usize;
                        let mut prev_match_end = 0usize;
                        let mut prev_nonempty = false;
                        loop {
                            let ms = m.start();
                            let me = m.end();
                            let skip_empty = ms == me && prev_nonempty && ms == prev_match_end;
                            if !skip_empty {
                                dst.extend_from_slice(&line[write_pos..ms]);
                                dst.extend_from_slice(rep);
                                prev_nonempty = me > ms;
                                prev_match_end = me;
                                write_pos = me;
                                if !sc.global {
                                    break;
                                }
                            }
                            let next_pos = if ms == me {
                                match advance_after_empty(line, me, subst_fast.wide_empty) {
                                    Some(np) => np,
                                    None => break,
                                }
                            } else {
                                me
                            };
                            if next_pos > line.len() {
                                break;
                            }
                            match re.find_at(line, next_pos) {
                                Some(nm) => m = nm,
                                None => break,
                            }
                        }
                        dst.extend_from_slice(&line[write_pos..]);
                    };
                    for entry in files {
                        let mut raw_rd: File = match entry {
                            None => match stdin.take() {
                                Some(f) => f,
                                None => continue,
                            },
                            Some(p) => match sed_open_file(p) {
                                Ok(f) => f,
                                Err((true, msg)) => {
                                    let _ = out.flush();
                                    return Some(Err(msg));
                                }
                                Err((false, msg)) => {
                                    if abort_on_read_err {
                                        return Some(Err(msg));
                                    }
                                    io.errf(format_args!("sed: {}\n", msg));
                                    had_read_err = true;
                                    continue;
                                }
                            },
                        };
                        let mut valid = 0usize;
                        let mut eof = false;
                        while !eof || valid > 0 {
                            while !eof && valid < line_buf.len() {
                                match raw_rd.read(&mut line_buf[valid..]) {
                                    Ok(0) => eof = true,
                                    Ok(n) => valid += n,
                                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                                    Err(e) => return Some(Err(sed_read_error(e))),
                                }
                            }
                            if valid == 0 {
                                break;
                            }
                            let cut = if eof {
                                valid
                            } else if let Some(nl) = memchr::memrchr(b'\n', &line_buf[..valid]) {
                                nl + 1
                            } else {
                                0
                            };
                            if cut == 0 {
                                line_buf.resize(line_buf.len() * 2, 0);
                                continue;
                            }
                            scratch.clear();
                            if unterminated_out {
                                scratch.push(b'\n');
                                unterminated_out = false;
                            }
                            let chunk = &line_buf[..cut];
                            let mut start = 0usize;
                            for nl in memchr::memchr_iter(b'\n', chunk) {
                                apply_line(&chunk[start..nl], &mut scratch);
                                scratch.push(b'\n');
                                start = nl + 1;
                            }
                            if start < chunk.len() {
                                apply_line(&chunk[start..], &mut scratch);
                                unterminated_out = true;
                            }
                            if !scratch.is_empty() {
                                if let Err(e) = out.write_all(&scratch) {
                                    return Some(Err(sed_write_error(e)));
                                }
                            }
                            if cut < valid {
                                line_buf.copy_within(cut..valid, 0);
                            }
                            valid -= cut;
                        }
                    }
                    return Some(match out.flush() {
                        Ok(()) => Ok(if had_read_err { 2 } else { 0 }),
                        Err(e) if is_broken_pipe(&e) => Ok(141),
                        Err(e) => Err(sed_write_error(e)),
                    });
                    }
                }
            }
        }
    }

    for c in cmds {
        if c.addr.start.is_some() || c.addr.negate {
            return None;
        }
        match &c.action {
            Action::Subst(sc) if matches!(sc.re, Some(SedRegex::Fast(ref f)) if !f.has_posix_alts()) && sc.wfile.is_none() && !sc.exec => {}
            _ => return None,
        }
    }
    let mut stdin = stdin;
    let mut line_buf = Vec::with_capacity(4096);
    let mut had_read_err = false;

    // Single-pass zero-allocation path for single `s/pat/repl/[g][N][p]` (including \u/\U/\l/\L/\E)
    if cmds.len() == 1 {
        if let Action::Subst(sc) = &cmds[0].action {
            {
                let fast = match sc.re.as_ref().unwrap() {
                    SedRegex::Fast(f) => f,
                    _ => unreachable!(),
                };
                let mut utf8_locs = fast.utf8.capture_locations();
                let want_nth = if sc.nth > 0 { sc.nth } else { 1 };
                let direct_stream = !sc.print && !quiet && want_nth <= 1;
                // Whole-chunk SIMD `memmem` fast path for unconditional literal `s/pat/rep/g`.
                let lit_subst = if direct_stream && sc.global && is_plain_lit_pat(fast) {
                    sc.simple_repl.as_deref().map(|rep| (memchr::memmem::Finder::new(fast.raw_pat.as_bytes()), fast.raw_pat.as_bytes(), rep))
                } else {
                    None
                };
                let mut scratch: Vec<u8> = if direct_stream { Vec::with_capacity(256 * 1024) } else { Vec::with_capacity(4096) };
                let mut unterminated_out = false;

                struct AnchorField {
                    delim: u8,
                    plus: bool,
                    captured: bool,
                    // None is [^D]. A positive class must exclude D too,
                    // so a scan never has to backtrack to another delimiter.
                    class: Option<Box<[bool; 256]>>,
                }
                struct AnchorDelimSpec {
                    segs: Vec<AnchorField>,
                    end_seg: Option<(u8, bool, bool)>, // trailing `([^D]*)$` / `([^D]+)$`
                    tail_kind: u8, // 0=none, 1=.*, 2=.+, 3=$
                }
                fn parse_sed_anchor_delim_cap(fast: &FastRegex, repl: &[SubstRepl]) -> Option<AnchorDelimSpec> {
                    if fast.icase {
                        return None;
                    }
                    let b = fast.raw_pat.as_bytes();
                    if b.first() != Some(&b'^') {
                        return None;
                    }
                    let mut i = 1usize;
                    let mut segs = Vec::new();
                    let mut end_seg: Option<(u8, bool, bool)> = None;
                    let mut n_groups = 0usize;
                    let parse_class_byte = |b: &[u8], pos: usize| -> Option<(u8, usize)> {
                        let c = *b.get(pos)?;
                        if c == b'\\' {
                            let esc = *b.get(pos + 1)?;
                            if esc < 0x80 && !esc.is_ascii_alphanumeric() && esc != b'\n' {
                                Some((esc, pos + 2))
                            } else {
                                None
                            }
                        } else if c < 0x80 && !matches!(c, b'\n' | b']' | b'^' | b'-') {
                            Some((c, pos + 1))
                        } else {
                            None
                        }
                    };
                    let match_lit_delim = |b: &[u8], pos: usize, d: u8| -> Option<usize> {
                        let c = *b.get(pos)?;
                        if c == b'\\' {
                            let esc = *b.get(pos + 1)?;
                            if esc == d && !esc.is_ascii_alphanumeric() { Some(pos + 2) } else { None }
                        } else if c == d && !matches!(c, b'.' | b'^' | b'$' | b'*' | b'+' | b'?' | b'(' | b')' | b'[' | b']' | b'{' | b'}' | b'|') {
                            Some(pos + 1)
                        } else {
                            None
                        }
                    };
                    while i < b.len() && segs.len() < 6 {
                        let save = i;
                        let captured = b.get(i) == Some(&b'(');
                        if captured { i += 1; }
                        if b.get(i) == Some(&b'[') && b.get(i + 1) != Some(&b'^') {
                            let close = i + memchr::memchr(b']', &b[i..])?;
                            let body = &b[i + 1..close];
                            if !body.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-')
                                || body.windows(2).any(|w| w == b"--")
                            {
                                return None;
                            }
                            let class = parse_sed_ascii_class_plus(fast.raw_pat.get(i..close + 2)?, false)?;
                            i = close + 2;
                            if captured {
                                if b.get(i) != Some(&b')') { return None; }
                                i += 1;
                                n_groups += 1;
                            }
                            let delim = *b.get(i)?;
                            if !delim.is_ascii() || delim == b'\\' || class[delim as usize] {
                                return None;
                            }
                            i = match_lit_delim(b, i, delim)?;
                            segs.push(AnchorField { delim, plus: true, captured, class: Some(class) });
                            continue;
                        }
                        if b.get(i) != Some(&b'[') {
                            i = save;
                            break;
                        }
                        let Some((d, next_i)) = parse_class_byte(b, i + 2) else {
                            i = save;
                            break;
                        };
                        if b.get(next_i) != Some(&b']') {
                            i = save;
                            break;
                        }
                        let plus = match b.get(next_i + 1) {
                            Some(&b'*') => false,
                            Some(&b'+') => true,
                            _ => {
                                i = save;
                                break;
                            }
                        };
                        let mut after = next_i + 2;
                        if captured {
                            if b.get(after) != Some(&b')') {
                                i = save;
                                break;
                            }
                            after += 1;
                        }
                        if let Some(after_d) = match_lit_delim(b, after, d) {
                            if captured { n_groups += 1; }
                            segs.push(AnchorField { delim: d, plus, captured, class: None });
                            i = after_d;
                        } else if b.get(after) == Some(&b'$') && after + 1 == b.len() {
                            if captured { n_groups += 1; }
                            end_seg = Some((d, plus, captured));
                            i = after + 1;
                            break;
                        } else {
                            i = save;
                            break;
                        }
                    }
                    if segs.is_empty() || n_groups > 6 {
                        return None;
                    }
                    let tail_kind = if end_seg.is_some() {
                        3u8
                    } else {
                        match &b[i..] {
                            b"" => 0u8,
                            b".*" | b".*$" => 1u8,
                            b".+" | b".+$" => 2u8,
                            b"$" => 3u8,
                            _ => return None,
                        }
                    };
                    if !repl.iter().all(|r| match r {
                        SubstRepl::Lit(_) => true,
                        SubstRepl::Group(g) => *g <= n_groups,
                        _ => false,
                    }) {
                        return None;
                    }
                    Some(AnchorDelimSpec { segs, end_seg, tail_kind })
                }

                // Chunked 256 KiB streaming modes for direct_stream single-cmd s///
                enum DirectMode<'a> {
                    AnchorPrefix(&'a [u8]),
                    AnchorSuffix(&'a [u8]),
                    AnchorDelimCap(AnchorDelimSpec),
                    LitFirst(memchr::memmem::Finder<'a>, &'a [u8], &'a [u8]),
                    LitIcase(&'a [u8], u8, u8, &'a [u8]),
                    ChunkAsciiClassPlus(Box<[bool; 256]>, &'a [u8]),
                    ChunkSingleClassCap(Box<[bool; 256]>),
                    ChunkSimpleRegex(&'a [u8]),
                    ChunkPrefixClassCap(memchr::memmem::Finder<'a>, usize, Box<[bool; 256]>, &'a [u8]),
                    ChunkTwoClassDelimCap(Box<[bool; 256]>, u8, Box<[bool; 256]>),
                    ChunkAnchoredTwoClassDelimRest(Box<[bool; 256]>, u8, Box<[bool; 256]>, Option<u8>, bool),
                    ChunkAnchoredThreeClassDelimRest(Box<[bool; 256]>, u8, Box<[bool; 256]>, u8, Box<[bool; 256]>, Option<u8>, bool),
                    ChunkThreeClassDelimCap(Box<[bool; 256]>, u8, Box<[bool; 256]>, u8, Box<[bool; 256]>),
                    ChunkFixedCapRegex(usize, usize),
                    ChunkTwoDelimCapRegex(usize, u8, usize),
                    ChunkCaptureRegex,
                    LineSimpleRegex(&'a [u8]),
                    LineCaptureRegex,
                }
                let direct_mode: Option<DirectMode<'_>> = if direct_stream && lit_subst.is_none() {
                    if let Some(rep) = sc.simple_repl.as_deref() {
                        if !fast.icase && fast.raw_pat == "^" {
                            Some(DirectMode::AnchorPrefix(rep))
                        } else if !fast.icase && fast.raw_pat == "$" {
                            Some(DirectMode::AnchorSuffix(rep))
                        } else if !sc.global && is_plain_lit_pat(fast) {
                            Some(DirectMode::LitFirst(
                                memchr::memmem::Finder::new(fast.raw_pat.as_bytes()),
                                fast.raw_pat.as_bytes(),
                                rep,
                            ))
                        } else if is_plain_ascii_icase_lit_pat(fast) {
                            let pb = fast.raw_pat.as_bytes();
                            Some(DirectMode::LitIcase(
                                pb,
                                pb[0].to_ascii_lowercase(),
                                pb[0].to_ascii_uppercase(),
                                rep,
                            ))
                        } else if is_re_chunk_safe(fast) {
                            if let Some(mut lut) = parse_sed_ascii_class_plus(&fast.raw_pat, fast.icase) {
                                // `sed` matches line-by-line (newline never inside pattern space).
                                lut[b'\n' as usize] = false;
                                Some(DirectMode::ChunkAsciiClassPlus(lut, rep))
                            } else {
                                Some(DirectMode::ChunkSimpleRegex(rep))
                            }
                        } else {
                            Some(DirectMode::LineSimpleRegex(rep))
                        }
                    } else if let Some(lut) = parse_sed_single_class_cap(fast, &sc.repl, sc.nth) {
                        Some(DirectMode::ChunkSingleClassCap(lut))
                    } else if let Some((lut1, mid, lut2)) = parse_sed_two_class_delim_cap(fast, &sc.repl) {
                        Some(DirectMode::ChunkTwoClassDelimCap(lut1, mid, lut2))
                    } else if let Some((lut1, mid, lut2, td, cap_rest)) = parse_sed_anchored_two_class_delim_rest(fast, &sc.repl, sc.nth) {
                        Some(DirectMode::ChunkAnchoredTwoClassDelimRest(lut1, mid, lut2, td, cap_rest))
                    } else if let Some((lut1, d1, lut2, d2, lut3, td, cap_rest)) = parse_sed_anchored_three_class_delim_rest(fast, &sc.repl, sc.nth) {
                        Some(DirectMode::ChunkAnchoredThreeClassDelimRest(lut1, d1, lut2, d2, lut3, td, cap_rest))
                    } else if let Some((lut1, d1, lut2, d2, lut3)) = parse_sed_three_class_delim_cap(fast, &sc.repl) {
                        Some(DirectMode::ChunkThreeClassDelimCap(lut1, d1, lut2, d2, lut3))
                    } else if is_re_chunk_safe(fast) {
                        if let Some((pre, lut, suf)) = parse_sed_prefix_class_cap(fast, &sc.repl) {
                            Some(DirectMode::ChunkPrefixClassCap(
                                memchr::memmem::Finder::new(pre),
                                pre.len(),
                                lut,
                                suf,
                            ))
                        } else if let Some((pre, suf)) = single_fixed_capture_offsets(fast, &sc.repl) {
                            Some(DirectMode::ChunkFixedCapRegex(pre, suf))
                        } else if let Some((pre, mid, suf)) = two_fixed_delim_captures(fast, &sc.repl) {
                            Some(DirectMode::ChunkTwoDelimCapRegex(pre, mid, suf))
                        } else {
                            Some(DirectMode::ChunkCaptureRegex)
                        }
                    } else if let Some(spec) = parse_sed_anchor_delim_cap(fast, &sc.repl) {
                        Some(DirectMode::AnchorDelimCap(spec))
                    } else {
                        Some(DirectMode::LineCaptureRegex)
                    }
                } else {
                    None
                };

                for entry in files {
                    let mut raw_rd: File = match entry {
                        None => match stdin.take() {
                            Some(f) => f,
                            None => continue,
                        },
                        Some(p) => match sed_open_file(p) {
                            Ok(f) => f,
                            Err((true, msg)) => {
                                let _ = out.flush();
                                return Some(Err(msg));
                            }
                            Err((false, msg)) => {
                                if abort_on_read_err {
                                    return Some(Err(msg));
                                }
                                io.errf(format_args!("sed: {}\n", msg));
                                had_read_err = true;
                                continue;
                            }
                        },
                    };
                    if let Some((ref finder, pat, rep)) = lit_subst {
                        if line_buf.len() < 256 * 1024 {
                            line_buf.resize(256 * 1024, 0);
                        }
                        let mut valid = 0usize;
                        let mut eof = false;
                        while !eof || valid > 0 {
                            while !eof && valid < line_buf.len() {
                                match raw_rd.read(&mut line_buf[valid..]) {
                                    Ok(0) => eof = true,
                                    Ok(n) => valid += n,
                                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                                    Err(e) => return Some(Err(sed_read_error(e))),
                                }
                            }
                            if valid == 0 {
                                break;
                            }
                            let cut = if eof {
                                valid
                            } else if let Some(nl) = memchr::memrchr(b'\n', &line_buf[..valid]) {
                                nl + 1
                            } else {
                                valid.saturating_sub(pat.len().saturating_sub(1))
                            };
                            if cut == 0 {
                                line_buf.resize(line_buf.len() * 2, 0);
                                continue;
                            }
                            if unterminated_out {
                                if let Err(e) = out.write_all(b"\n") {
                                    return Some(Err(sed_write_error(e)));
                                }
                                unterminated_out = false;
                            }
                            let chunk = &line_buf[..cut];
                            scratch.clear();
                            let mut last = 0usize;
                            for pos in finder.find_iter(chunk) {
                                scratch.extend_from_slice(&chunk[last..pos]);
                                scratch.extend_from_slice(rep);
                                last = pos + pat.len();
                            }
                            let wr = if last == 0 {
                                out.write_all(chunk)
                            } else {
                                scratch.extend_from_slice(&chunk[last..]);
                                out.write_all(&scratch)
                            };
                            if let Err(e) = wr {
                                return Some(Err(sed_write_error(e)));
                            }
                            if eof && cut == valid {
                                unterminated_out = chunk.last().copied().is_some_and(|b| b != b'\n');
                            }
                            if cut < valid {
                                line_buf.copy_within(cut..valid, 0);
                            }
                            valid -= cut;
                        }
                        continue;
                    }
                    if let Some(ref mode) = direct_mode {
                        if line_buf.len() < 256 * 1024 {
                            line_buf.resize(256 * 1024, 0);
                        }
                        let mut valid = 0usize;
                        let mut eof = false;
                        let line_simple = |sb: &[u8], rep: &[u8], dst: &mut Vec<u8>| {
                            let re = &fast.utf8;
                            let Some(first_m) = re.find(sb) else {
                                dst.extend_from_slice(sb);
                                return;
                            };
                            let mut m = first_m;
                            let mut write_pos = 0usize;
                            let mut prev_match_end = 0usize;
                            let mut prev_nonempty = false;
                            loop {
                                let ms = m.start();
                                let me = m.end();
                                let skip_empty = ms == me && prev_nonempty && ms == prev_match_end;
                                if !skip_empty {
                                    dst.extend_from_slice(&sb[write_pos..ms]);
                                    dst.extend_from_slice(rep);
                                    prev_nonempty = me > ms;
                                    prev_match_end = me;
                                    write_pos = me;
                                    if !sc.global {
                                        break;
                                    }
                                }
                                let next_pos = if ms == me {
                                    match advance_after_empty(sb, me, fast.wide_empty) {
                                        Some(np) => np,
                                        None => break,
                                    }
                                } else {
                                    me
                                };
                                if next_pos > sb.len() {
                                    break;
                                }
                                match re.find_at(sb, next_pos) {
                                    Some(nm) => m = nm,
                                    None => break,
                                }
                            }
                            dst.extend_from_slice(&sb[write_pos..]);
                        };
                        while !eof || valid > 0 {
                            while !eof && valid < line_buf.len() {
                                match raw_rd.read(&mut line_buf[valid..]) {
                                    Ok(0) => eof = true,
                                    Ok(n) => valid += n,
                                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                                    Err(e) => return Some(Err(sed_read_error(e))),
                                }
                            }
                            if valid == 0 {
                                break;
                            }
                            let cut = if eof {
                                valid
                            } else if let Some(nl) = memchr::memrchr(b'\n', &line_buf[..valid]) {
                                nl + 1
                            } else {
                                0
                            };
                            if cut == 0 {
                                line_buf.resize(line_buf.len() * 2, 0);
                                continue;
                            }
                            let chunk = &line_buf[..cut];
                            match mode {
                                DirectMode::LitFirst(finder, pat, rep) => {
                                    if unterminated_out {
                                        if let Err(e) = out.write_all(b"\n") {
                                            return Some(Err(sed_write_error(e)));
                                        }
                                        unterminated_out = false;
                                    }
                                    scratch.clear();
                                    let mut write_pos = 0usize;
                                    let mut search_pos = 0usize;
                                    while search_pos < chunk.len() {
                                        let Some(rel) = finder.find(&chunk[search_pos..]) else { break };
                                        let ms = search_pos + rel;
                                        let me = ms + pat.len();
                                        scratch.extend_from_slice(&chunk[write_pos..ms]);
                                        scratch.extend_from_slice(rep);
                                        write_pos = me;
                                        search_pos = match memchr::memchr(b'\n', &chunk[me..]) {
                                            Some(r) => me + r + 1,
                                            None => break,
                                        };
                                    }
                                    let wr = if write_pos == 0 {
                                        out.write_all(chunk)
                                    } else {
                                        scratch.extend_from_slice(&chunk[write_pos..]);
                                        out.write_all(&scratch)
                                    };
                                    if let Err(e) = wr {
                                        return Some(Err(sed_write_error(e)));
                                    }
                                    if eof && cut == valid {
                                        unterminated_out = chunk.last().copied().is_some_and(|b| b != b'\n');
                                    }
                                }
                                DirectMode::LitIcase(pat, lo0, hi0, rep) if chunk.is_ascii() => {
                                    if unterminated_out {
                                        if let Err(e) = out.write_all(b"\n") {
                                            return Some(Err(sed_write_error(e)));
                                        }
                                        unterminated_out = false;
                                    }
                                    scratch.clear();
                                    let plen = pat.len();
                                    let mut write_pos = 0usize;
                                    let mut search_pos = 0usize;
                                    while search_pos + plen <= chunk.len() {
                                        let hit = if lo0 == hi0 {
                                            memchr::memchr(*lo0, &chunk[search_pos..chunk.len() - plen + 1])
                                        } else {
                                            memchr::memchr2(*lo0, *hi0, &chunk[search_pos..chunk.len() - plen + 1])
                                        };
                                        let Some(rel) = hit else { break };
                                        let ms = search_pos + rel;
                                        if plen == 1 || chunk[ms + 1..ms + plen].eq_ignore_ascii_case(&pat[1..]) {
                                            scratch.extend_from_slice(&chunk[write_pos..ms]);
                                            scratch.extend_from_slice(rep);
                                            let me = ms + plen;
                                            write_pos = me;
                                            if sc.global {
                                                search_pos = me;
                                            } else {
                                                search_pos = match memchr::memchr(b'\n', &chunk[me..]) {
                                                    Some(r) => me + r + 1,
                                                    None => break,
                                                };
                                            }
                                        } else {
                                            search_pos = ms + 1;
                                        }
                                    }
                                    let wr = if write_pos == 0 {
                                        out.write_all(chunk)
                                    } else {
                                        scratch.extend_from_slice(&chunk[write_pos..]);
                                        out.write_all(&scratch)
                                    };
                                    if let Err(e) = wr {
                                        return Some(Err(sed_write_error(e)));
                                    }
                                    if eof && cut == valid {
                                        unterminated_out = chunk.last().copied().is_some_and(|b| b != b'\n');
                                    }
                                }
                                DirectMode::LitIcase(_, _, _, rep) => {
                                    if unterminated_out {
                                        if let Err(e) = out.write_all(b"\n") {
                                            return Some(Err(sed_write_error(e)));
                                        }
                                        unterminated_out = false;
                                    }
                                    scratch.clear();
                                    let mut pos = 0usize;
                                    for nl in memchr::memchr_iter(b'\n', chunk) {
                                        line_simple(&chunk[pos..nl], rep, &mut scratch);
                                        scratch.push(b'\n');
                                        pos = nl + 1;
                                    }
                                    if pos < chunk.len() {
                                        line_simple(&chunk[pos..], rep, &mut scratch);
                                        unterminated_out = true;
                                    }
                                    if let Err(e) = out.write_all(&scratch) {
                                        return Some(Err(sed_write_error(e)));
                                    }
                                }
                                DirectMode::ChunkAsciiClassPlus(ref lut, rep)
                                    if chunk.is_ascii() || std::str::from_utf8(chunk).is_ok() =>
                                {
                                    if unterminated_out {
                                        if let Err(e) = out.write_all(b"\n") {
                                            return Some(Err(sed_write_error(e)));
                                        }
                                        unterminated_out = false;
                                    }
                                    scratch.clear();
                                    let mut write_pos = 0usize;
                                    let mut i = 0usize;
                                    let len = chunk.len();
                                    if sc.global {
                                        while i < len {
                                            if lut[chunk[i] as usize] {
                                                let ms = i;
                                                i += 1;
                                                while i < len && lut[chunk[i] as usize] {
                                                    i += 1;
                                                }
                                                scratch.extend_from_slice(&chunk[write_pos..ms]);
                                                scratch.extend_from_slice(rep);
                                                write_pos = i;
                                            } else {
                                                i += 1;
                                            }
                                        }
                                    } else {
                                        while i < len {
                                            if lut[chunk[i] as usize] {
                                                let ms = i;
                                                i += 1;
                                                while i < len && lut[chunk[i] as usize] {
                                                    i += 1;
                                                }
                                                scratch.extend_from_slice(&chunk[write_pos..ms]);
                                                scratch.extend_from_slice(rep);
                                                write_pos = i;
                                                i = match memchr::memchr(b'\n', &chunk[i..]) {
                                                    Some(r) => i + r + 1,
                                                    None => break,
                                                };
                                            } else {
                                                i += 1;
                                            }
                                        }
                                    }
                                    let wr = if write_pos == 0 {
                                        out.write_all(chunk)
                                    } else {
                                        scratch.extend_from_slice(&chunk[write_pos..]);
                                        out.write_all(&scratch)
                                    };
                                    if let Err(e) = wr {
                                        return Some(Err(sed_write_error(e)));
                                    }
                                    if eof && cut == valid {
                                        unterminated_out = chunk.last().copied().is_some_and(|b| b != b'\n');
                                    }
                                }
                                DirectMode::ChunkSimpleRegex(rep)
                                    if chunk.is_ascii() || std::str::from_utf8(chunk).is_ok() =>
                                {
                                    if unterminated_out {
                                        if let Err(e) = out.write_all(b"\n") {
                                            return Some(Err(sed_write_error(e)));
                                        }
                                        unterminated_out = false;
                                    }
                                    scratch.clear();
                                    let mut write_pos = 0usize;
                                    if sc.global {
                                        for m in fast.utf8.find_iter(chunk) {
                                            scratch.extend_from_slice(&chunk[write_pos..m.start()]);
                                            scratch.extend_from_slice(rep);
                                            write_pos = m.end();
                                        }
                                    } else {
                                        let mut search_pos = 0usize;
                                        while search_pos < chunk.len() {
                                            let Some(m) = fast.utf8.find_at(chunk, search_pos) else { break };
                                            scratch.extend_from_slice(&chunk[write_pos..m.start()]);
                                            scratch.extend_from_slice(rep);
                                            write_pos = m.end();
                                            search_pos = match memchr::memchr(b'\n', &chunk[m.end()..]) {
                                                Some(r) => m.end() + r + 1,
                                                None => break,
                                            };
                                        }
                                    }
                                    let wr = if write_pos == 0 {
                                        out.write_all(chunk)
                                    } else {
                                        scratch.extend_from_slice(&chunk[write_pos..]);
                                        out.write_all(&scratch)
                                    };
                                    if let Err(e) = wr {
                                        return Some(Err(sed_write_error(e)));
                                    }
                                    if eof && cut == valid {
                                        unterminated_out = chunk.last().copied().is_some_and(|b| b != b'\n');
                                    }
                                }
                                DirectMode::ChunkPrefixClassCap(finder, pre_len, lut, suf)
                                    if !lut[0x80] || chunk.is_ascii() || std::str::from_utf8(chunk).is_ok() =>
                                {
                                    if unterminated_out {
                                        if let Err(e) = out.write_all(b"\n") {
                                            return Some(Err(sed_write_error(e)));
                                        }
                                        unterminated_out = false;
                                    }
                                    let changed = subst_prefix_class_cap_chunk(
                                        chunk, finder, *pre_len, lut, suf, &sc.repl, sc.global, &mut scratch,
                                    );
                                    let wr = if changed { out.write_all(&scratch) } else { out.write_all(chunk) };
                                    if let Err(e) = wr {
                                        return Some(Err(sed_write_error(e)));
                                    }
                                    if eof && cut == valid {
                                        unterminated_out = chunk.last().copied().is_some_and(|b| b != b'\n');
                                    }
                                }
                                DirectMode::ChunkTwoClassDelimCap(lut1, mid, lut2)
                                    if (!lut1[0x80] && !lut2[0x80]) || chunk.is_ascii() || std::str::from_utf8(chunk).is_ok() =>
                                {
                                    if unterminated_out {
                                        if let Err(e) = out.write_all(b"\n") {
                                            return Some(Err(sed_write_error(e)));
                                        }
                                        unterminated_out = false;
                                    }
                                    let changed = subst_two_class_delim_cap_chunk(
                                        chunk, lut1, *mid, lut2, &sc.repl, sc.global, &mut scratch,
                                    );
                                    let wr = if changed { out.write_all(&scratch) } else { out.write_all(chunk) };
                                    if let Err(e) = wr {
                                        return Some(Err(sed_write_error(e)));
                                    }
                                    if eof && cut == valid {
                                        unterminated_out = chunk.last().copied().is_some_and(|b| b != b'\n');
                                    }
                                }
                                DirectMode::ChunkSingleClassCap(lut)
                                    if !lut[0x80] || chunk.is_ascii() || std::str::from_utf8(chunk).is_ok() =>
                                {
                                    if unterminated_out {
                                        if let Err(e) = out.write_all(b"\n") {
                                            return Some(Err(sed_write_error(e)));
                                        }
                                        unterminated_out = false;
                                    }
                                    let changed = subst_single_class_cap_chunk(
                                        chunk, lut, &sc.repl, sc.global, &mut scratch,
                                    );
                                    let wr = if changed { out.write_all(&scratch) } else { out.write_all(chunk) };
                                    if let Err(e) = wr {
                                        return Some(Err(sed_write_error(e)));
                                    }
                                    if eof && cut == valid {
                                        unterminated_out = chunk.last().copied().is_some_and(|b| b != b'\n');
                                    }
                                }
                                DirectMode::ChunkAnchoredTwoClassDelimRest(lut1, mid, lut2, td, cap_rest)
                                    if (!lut1[0x80] && !lut2[0x80]) || chunk.is_ascii() || std::str::from_utf8(chunk).is_ok() =>
                                {
                                    if unterminated_out {
                                        if let Err(e) = out.write_all(b"\n") {
                                            return Some(Err(sed_write_error(e)));
                                        }
                                        unterminated_out = false;
                                    }
                                    let changed = subst_anchored_two_class_delim_rest_chunk(
                                        chunk, lut1, *mid, lut2, *td, *cap_rest, &sc.repl, &mut scratch,
                                    );
                                    let wr = if changed { out.write_all(&scratch) } else { out.write_all(chunk) };
                                    if let Err(e) = wr {
                                        return Some(Err(sed_write_error(e)));
                                    }
                                    if eof && cut == valid {
                                        unterminated_out = chunk.last().copied().is_some_and(|b| b != b'\n');
                                    }
                                }
                                DirectMode::ChunkAnchoredThreeClassDelimRest(lut1, d1, lut2, d2, lut3, td, cap_rest)
                                    if (!lut1[0x80] && !lut2[0x80] && !lut3[0x80])
                                        || chunk.is_ascii()
                                        || std::str::from_utf8(chunk).is_ok() =>
                                {
                                    if unterminated_out {
                                        if let Err(e) = out.write_all(b"\n") {
                                            return Some(Err(sed_write_error(e)));
                                        }
                                        unterminated_out = false;
                                    }
                                    let changed = subst_anchored_three_class_delim_rest_chunk(
                                        chunk, lut1, *d1, lut2, *d2, lut3, *td, *cap_rest, &sc.repl, &mut scratch,
                                    );
                                    let wr = if changed { out.write_all(&scratch) } else { out.write_all(chunk) };
                                    if let Err(e) = wr {
                                        return Some(Err(sed_write_error(e)));
                                    }
                                    if eof && cut == valid {
                                        unterminated_out = chunk.last().copied().is_some_and(|b| b != b'\n');
                                    }
                                }
                                DirectMode::ChunkThreeClassDelimCap(lut1, d1, lut2, d2, lut3)
                                    if (!lut1[0x80] && !lut2[0x80] && !lut3[0x80])
                                        || chunk.is_ascii()
                                        || std::str::from_utf8(chunk).is_ok() =>
                                {
                                    if unterminated_out {
                                        if let Err(e) = out.write_all(b"\n") {
                                            return Some(Err(sed_write_error(e)));
                                        }
                                        unterminated_out = false;
                                    }
                                    let changed = subst_three_class_delim_cap_chunk(
                                        chunk, lut1, *d1, lut2, *d2, lut3, &sc.repl, sc.global, &mut scratch,
                                    );
                                    let wr = if changed { out.write_all(&scratch) } else { out.write_all(chunk) };
                                    if let Err(e) = wr {
                                        return Some(Err(sed_write_error(e)));
                                    }
                                    if eof && cut == valid {
                                        unterminated_out = chunk.last().copied().is_some_and(|b| b != b'\n');
                                    }
                                }
                                DirectMode::ChunkFixedCapRegex(pre, suf)
                                    if chunk.is_ascii() || std::str::from_utf8(chunk).is_ok() =>
                                {
                                    if unterminated_out {
                                        if let Err(e) = out.write_all(b"\n") {
                                            return Some(Err(sed_write_error(e)));
                                        }
                                        unterminated_out = false;
                                    }
                                    scratch.clear();
                                    let mut write_pos = 0usize;
                                    if sc.global {
                                        for m in fast.utf8.find_iter(chunk) {
                                            scratch.extend_from_slice(&chunk[write_pos..m.start()]);
                                            push_repl_fixed_cap(&sc.repl, chunk, m.start(), m.end(), *pre, *suf, &mut scratch);
                                            write_pos = m.end();
                                        }
                                    } else {
                                        let mut search_pos = 0usize;
                                        while search_pos < chunk.len() {
                                            let Some(m) = fast.utf8.find_at(chunk, search_pos) else { break };
                                            scratch.extend_from_slice(&chunk[write_pos..m.start()]);
                                            push_repl_fixed_cap(&sc.repl, chunk, m.start(), m.end(), *pre, *suf, &mut scratch);
                                            write_pos = m.end();
                                            search_pos = match memchr::memchr(b'\n', &chunk[m.end()..]) {
                                                Some(r) => m.end() + r + 1,
                                                None => break,
                                            };
                                        }
                                    }
                                    let wr = if write_pos == 0 {
                                        out.write_all(chunk)
                                    } else {
                                        scratch.extend_from_slice(&chunk[write_pos..]);
                                        out.write_all(&scratch)
                                    };
                                    if let Err(e) = wr {
                                        return Some(Err(sed_write_error(e)));
                                    }
                                    if eof && cut == valid {
                                        unterminated_out = chunk.last().copied().is_some_and(|b| b != b'\n');
                                    }
                                }
                                DirectMode::ChunkTwoDelimCapRegex(pre, mid, suf)
                                    if chunk.is_ascii() || std::str::from_utf8(chunk).is_ok() =>
                                {
                                    if unterminated_out {
                                        if let Err(e) = out.write_all(b"\n") {
                                            return Some(Err(sed_write_error(e)));
                                        }
                                        unterminated_out = false;
                                    }
                                    scratch.clear();
                                    let mut write_pos = 0usize;
                                    if sc.global {
                                        for m in fast.utf8.find_iter(chunk) {
                                            scratch.extend_from_slice(&chunk[write_pos..m.start()]);
                                            push_repl_two_delim_cap(&sc.repl, chunk, m.start(), m.end(), *pre, *mid, *suf, &mut scratch);
                                            write_pos = m.end();
                                        }
                                    } else {
                                        let mut search_pos = 0usize;
                                        while search_pos < chunk.len() {
                                            let Some(m) = fast.utf8.find_at(chunk, search_pos) else { break };
                                            scratch.extend_from_slice(&chunk[write_pos..m.start()]);
                                            push_repl_two_delim_cap(&sc.repl, chunk, m.start(), m.end(), *pre, *mid, *suf, &mut scratch);
                                            write_pos = m.end();
                                            search_pos = match memchr::memchr(b'\n', &chunk[m.end()..]) {
                                                Some(r) => m.end() + r + 1,
                                                None => break,
                                            };
                                        }
                                    }
                                    let wr = if write_pos == 0 {
                                        out.write_all(chunk)
                                    } else {
                                        scratch.extend_from_slice(&chunk[write_pos..]);
                                        out.write_all(&scratch)
                                    };
                                    if let Err(e) = wr {
                                        return Some(Err(sed_write_error(e)));
                                    }
                                    if eof && cut == valid {
                                        unterminated_out = chunk.last().copied().is_some_and(|b| b != b'\n');
                                    }
                                }
                                DirectMode::ChunkCaptureRegex
                                    if chunk.is_ascii() || std::str::from_utf8(chunk).is_ok() =>
                                {
                                    if unterminated_out {
                                        if let Err(e) = out.write_all(b"\n") {
                                            return Some(Err(sed_write_error(e)));
                                        }
                                        unterminated_out = false;
                                    }
                                    scratch.clear();
                                    let mut write_pos = 0usize;
                                    let mut search_pos = 0usize;
                                    while search_pos < chunk.len() {
                                        let Some(fm) = fast.utf8.find_at(chunk, search_pos) else {
                                            break;
                                        };
                                        let (ms, me) = (fm.start(), fm.end());
                                        let sub = &chunk[ms..me];
                                        scratch.extend_from_slice(&chunk[write_pos..ms]);
                                        if fast.utf8.captures_read(&mut utf8_locs, sub).is_some_and(|cm| cm.start() == 0 && cm.end() == sub.len()) {
                                            push_repl_locs(&sc.repl, &utf8_locs, sub, &mut scratch);
                                        } else if fast.utf8.captures_read_at(&mut utf8_locs, chunk, ms).is_some() {
                                            push_repl_locs(&sc.repl, &utf8_locs, chunk, &mut scratch);
                                        }
                                        write_pos = me;
                                        search_pos = if sc.global {
                                            me
                                        } else {
                                            match memchr::memchr(b'\n', &chunk[me..]) {
                                                Some(r) => me + r + 1,
                                                None => break,
                                            }
                                        };
                                    }
                                    let wr = if write_pos == 0 {
                                        out.write_all(chunk)
                                    } else {
                                        scratch.extend_from_slice(&chunk[write_pos..]);
                                        out.write_all(&scratch)
                                    };
                                    if let Err(e) = wr {
                                        return Some(Err(sed_write_error(e)));
                                    }
                                    if eof && cut == valid {
                                        unterminated_out = chunk.last().copied().is_some_and(|b| b != b'\n');
                                    }
                                }
                                DirectMode::AnchorPrefix(rep) => {
                                    scratch.clear();
                                    if unterminated_out {
                                        scratch.push(b'\n');
                                        unterminated_out = false;
                                    }
                                    let mut start = 0usize;
                                    for nl in memchr::memchr_iter(b'\n', chunk) {
                                        scratch.extend_from_slice(rep);
                                        scratch.extend_from_slice(&chunk[start..=nl]);
                                        start = nl + 1;
                                    }
                                    if start < chunk.len() {
                                        scratch.extend_from_slice(rep);
                                        scratch.extend_from_slice(&chunk[start..]);
                                        unterminated_out = true;
                                    }
                                    if !scratch.is_empty() {
                                        if let Err(e) = out.write_all(&scratch) {
                                            return Some(Err(sed_write_error(e)));
                                        }
                                    }
                                }
                                DirectMode::AnchorSuffix(rep) => {
                                    scratch.clear();
                                    if unterminated_out {
                                        scratch.push(b'\n');
                                        unterminated_out = false;
                                    }
                                    let mut start = 0usize;
                                    for nl in memchr::memchr_iter(b'\n', chunk) {
                                        scratch.extend_from_slice(&chunk[start..nl]);
                                        scratch.extend_from_slice(rep);
                                        scratch.push(b'\n');
                                        start = nl + 1;
                                    }
                                    if start < chunk.len() {
                                        scratch.extend_from_slice(&chunk[start..]);
                                        scratch.extend_from_slice(rep);
                                        unterminated_out = true;
                                    }
                                    if !scratch.is_empty() {
                                        if let Err(e) = out.write_all(&scratch) {
                                            return Some(Err(sed_write_error(e)));
                                        }
                                    }
                                }
                                DirectMode::LineSimpleRegex(rep)
                                | DirectMode::ChunkSimpleRegex(rep)
                                | DirectMode::ChunkAsciiClassPlus(_, rep) => {
                                    scratch.clear();
                                    if unterminated_out {
                                        scratch.push(b'\n');
                                        unterminated_out = false;
                                    }
                                    let mut start = 0usize;
                                    for nl in memchr::memchr_iter(b'\n', chunk) {
                                        line_simple(&chunk[start..nl], rep, &mut scratch);
                                        scratch.push(b'\n');
                                        start = nl + 1;
                                    }
                                    if start < chunk.len() {
                                        line_simple(&chunk[start..], rep, &mut scratch);
                                        unterminated_out = true;
                                    }
                                    if !scratch.is_empty() {
                                        if let Err(e) = out.write_all(&scratch) {
                                            return Some(Err(sed_write_error(e)));
                                        }
                                    }
                                }
                                DirectMode::AnchorDelimCap(spec)
                                    if chunk.is_ascii() || std::str::from_utf8(chunk).is_ok() =>
                                {
                                    scratch.clear();
                                    if unterminated_out {
                                        scratch.push(b'\n');
                                        unterminated_out = false;
                                    }
                                    let emit_line = |line: &[u8], dst: &mut Vec<u8>| {
                                        let mut groups = [(0usize, 0usize); 7];
                                        let mut gi = 1usize;
                                        let mut pos = 0usize;
                                        for field in &spec.segs {
                                            let start = pos;
                                            if let Some(class) = &field.class {
                                                while pos < line.len() && class[line[pos] as usize] {
                                                    pos += 1;
                                                }
                                                if line.get(pos) != Some(&field.delim) {
                                                    dst.extend_from_slice(line);
                                                    return;
                                                }
                                            } else if let Some(rel) = memchr::memchr(field.delim, &line[pos..]) {
                                                pos += rel;
                                            } else {
                                                dst.extend_from_slice(line);
                                                return;
                                            }
                                            if field.plus && pos == start {
                                                dst.extend_from_slice(line);
                                                return;
                                            }
                                            if field.captured {
                                                groups[gi] = (start, pos);
                                                gi += 1;
                                            }
                                            pos += 1;
                                        }
                                        let match_end = if let Some((d, plus, cap)) = spec.end_seg {
                                            let tail = &line[pos..];
                                            if (plus && tail.is_empty()) || memchr::memchr(d, tail).is_some() {
                                                dst.extend_from_slice(line);
                                                return;
                                            }
                                            if cap {
                                                groups[gi] = (pos, line.len());
                                            }
                                            line.len()
                                        } else {
                                            match spec.tail_kind {
                                                0 => pos,
                                                1 => line.len(),
                                                2 => {
                                                    if pos >= line.len() {
                                                        dst.extend_from_slice(line);
                                                        return;
                                                    }
                                                    line.len()
                                                }
                                                _ => {
                                                    if pos != line.len() {
                                                        dst.extend_from_slice(line);
                                                        return;
                                                    }
                                                    pos
                                                }
                                            }
                                        };
                                        groups[0] = (0, match_end);
                                        for r in &sc.repl {
                                            match r {
                                                SubstRepl::Lit(lit) => dst.extend_from_slice(lit),
                                                SubstRepl::Group(g) => {
                                                    let (s, e) = groups[*g];
                                                    dst.extend_from_slice(&line[s..e]);
                                                }
                                                SubstRepl::Case(..) => {}
                                            }
                                        }
                                        if match_end < line.len() {
                                            dst.extend_from_slice(&line[match_end..]);
                                        }
                                    };
                                    let mut start = 0usize;
                                    for nl in memchr::memchr_iter(b'\n', chunk) {
                                        emit_line(&chunk[start..nl], &mut scratch);
                                        scratch.push(b'\n');
                                        start = nl + 1;
                                    }
                                    if start < chunk.len() {
                                        emit_line(&chunk[start..], &mut scratch);
                                        unterminated_out = true;
                                    }
                                    if !scratch.is_empty() {
                                        if let Err(e) = out.write_all(&scratch) {
                                            return Some(Err(sed_write_error(e)));
                                        }
                                    }
                                }
                                DirectMode::LineCaptureRegex
                                | DirectMode::AnchorDelimCap(_)
                                | DirectMode::ChunkCaptureRegex
                                | DirectMode::ChunkPrefixClassCap(_, _, _, _)
                                | DirectMode::ChunkSingleClassCap(_)
                                | DirectMode::ChunkTwoClassDelimCap(_, _, _)
                                | DirectMode::ChunkAnchoredTwoClassDelimRest(_, _, _, _, _)
                                | DirectMode::ChunkAnchoredThreeClassDelimRest(_, _, _, _, _, _, _)
                                | DirectMode::ChunkThreeClassDelimCap(_, _, _, _, _)
                                | DirectMode::ChunkFixedCapRegex(_, _)
                                | DirectMode::ChunkTwoDelimCapRegex(_, _, _) => {
                                    scratch.clear();
                                    if unterminated_out {
                                        scratch.push(b'\n');
                                        unterminated_out = false;
                                    }
                                    let mut line_cap = |sb: &[u8], dst: &mut Vec<u8>| {
                                        let (re, locs) = (&fast.utf8, &mut utf8_locs);
                                        let Some(first_m) = re.captures_read(locs, sb) else {
                                            dst.extend_from_slice(sb);
                                            return;
                                        };
                                        let mut m = first_m;
                                        let mut write_pos = 0usize;
                                        let mut prev_match_end = 0usize;
                                        let mut prev_nonempty = false;
                                        loop {
                                            let ms = m.start();
                                            let me = m.end();
                                            let skip_empty = ms == me && prev_nonempty && ms == prev_match_end;
                                            if !skip_empty {
                                                dst.extend_from_slice(&sb[write_pos..ms]);
                                                push_repl_locs(&sc.repl, locs, sb, dst);
                                                prev_nonempty = me > ms;
                                                prev_match_end = me;
                                                write_pos = me;
                                                if !sc.global {
                                                    break;
                                                }
                                            }
                                            let next_pos = if ms == me {
                                                match advance_after_empty(sb, me, fast.wide_empty) {
                                                    Some(np) => np,
                                                    None => break,
                                                }
                                            } else {
                                                me
                                            };
                                            if next_pos > sb.len() {
                                                break;
                                            }
                                            match re.captures_read_at(locs, sb, next_pos) {
                                                Some(nm) => m = nm,
                                                None => break,
                                            }
                                        }
                                        dst.extend_from_slice(&sb[write_pos..]);
                                    };
                                    let mut start = 0usize;
                                    for nl in memchr::memchr_iter(b'\n', chunk) {
                                        line_cap(&chunk[start..nl], &mut scratch);
                                        scratch.push(b'\n');
                                        start = nl + 1;
                                    }
                                    if start < chunk.len() {
                                        line_cap(&chunk[start..], &mut scratch);
                                        unterminated_out = true;
                                    }
                                    if !scratch.is_empty() {
                                        if let Err(e) = out.write_all(&scratch) {
                                            return Some(Err(sed_write_error(e)));
                                        }
                                    }
                                }
                            }
                            if cut < valid {
                                line_buf.copy_within(cut..valid, 0);
                            }
                            valid -= cut;
                        }
                        continue;
                    }
                    let mut rd = BufReader::with_capacity(64 * 1024, raw_rd);
                    loop {
                        line_buf.clear();
                        match rd.read_until(b'\n', &mut line_buf) {
                            Ok(0) => break,
                            Ok(_) => {}
                            Err(e) => return Some(Err(sed_read_error(e))),
                        }
                        let had_nl = line_buf.last() == Some(&b'\n');
                        if had_nl {
                            line_buf.pop();
                        }
                        let sb = line_buf.as_slice();
                        let (re, locs) = (&fast.utf8, &mut utf8_locs);
                        let Some(first_m) = re.captures_read(locs, sb) else {
                            if !quiet {
                                let res = (|| -> std::io::Result<()> {
                                    if unterminated_out {
                                        out.write_all(b"\n")?;
                                        unterminated_out = false;
                                    }
                                    out.write_all(sb)?;
                                    if had_nl {
                                        out.write_all(b"\n")?;
                                    } else {
                                        unterminated_out = true;
                                    }
                                    Ok(())
                                })();
                                if let Err(e) = res {
                                    return Some(Err(sed_write_error(e)));
                                }
                            }
                            continue;
                        };
                        if direct_stream {
                            let res: std::io::Result<()> = (|| {
                                if unterminated_out {
                                    out.write_all(b"\n")?;
                                    unterminated_out = false;
                                }
                                let mut m = first_m;
                                let mut write_pos = 0usize;
                                let mut prev_match_end = 0usize;
                                let mut prev_nonempty = false;
                                loop {
                                    let ms = m.start();
                                    let me = m.end();
                                    let skip_empty = ms == me && prev_nonempty && ms == prev_match_end;
                                    if !skip_empty {
                                        if ms > write_pos {
                                            out.write_all(&sb[write_pos..ms])?;
                                        }
                                        write_repl_locs(&sc.repl, locs, sb, out)?;
                                        prev_nonempty = me > ms;
                                        prev_match_end = me;
                                        write_pos = me;
                                        if !sc.global {
                                            break;
                                        }
                                    }
                                    let next_pos = if ms == me {
                                        match advance_after_empty(sb, me, fast.wide_empty) {
                                            Some(np) => np,
                                            None => break,
                                        }
                                    } else {
                                        me
                                    };
                                    if next_pos > sb.len() {
                                        break;
                                    }
                                    match re.captures_read_at(locs, sb, next_pos) {
                                        Some(nm) => m = nm,
                                        None => break,
                                    }
                                }
                                if write_pos < sb.len() {
                                    out.write_all(&sb[write_pos..])?;
                                }
                                if had_nl {
                                    out.write_all(b"\n")?;
                                } else {
                                    unterminated_out = true;
                                }
                                Ok(())
                            })();
                            if let Err(e) = res {
                                return Some(Err(sed_write_error(e)));
                            }
                        } else {
                            scratch.clear();
                            let mut m = first_m;
                            let mut write_pos = 0usize;
                            let mut prev_match_end = 0usize;
                            let mut idx = 0usize;
                            let mut did = false;
                            let mut prev_nonempty = false;
                            loop {
                                let ms = m.start();
                                let me = m.end();
                                let skip_empty = ms == me && prev_nonempty && ms == prev_match_end;
                                if !skip_empty {
                                    idx += 1;
                                    prev_nonempty = me > ms;
                                    prev_match_end = me;
                                    if idx == want_nth || (sc.global && idx >= want_nth) {
                                        did = true;
                                        scratch.extend_from_slice(&sb[write_pos..ms]);
                                        let _ = write_repl_locs(&sc.repl, locs, sb, &mut scratch);
                                        write_pos = me;
                                        if !sc.global {
                                            break;
                                        }
                                    }
                                }
                                let next_pos = if ms == me {
                                    match advance_after_empty(sb, me, fast.wide_empty) {
                                        Some(np) => np,
                                        None => break,
                                    }
                                } else {
                                    me
                                };
                                if next_pos > sb.len() {
                                    break;
                                }
                                match re.captures_read_at(locs, sb, next_pos) {
                                    Some(nm) => m = nm,
                                    None => break,
                                }
                            }
                            let final_bytes = if did {
                                scratch.extend_from_slice(&sb[write_pos..]);
                                scratch.as_slice()
                            } else {
                                sb
                            };
                            if did && sc.print {
                                let res = (|| -> std::io::Result<()> {
                                    if unterminated_out {
                                        out.write_all(b"\n")?;
                                        unterminated_out = false;
                                    }
                                    out.write_all(final_bytes)?;
                                    if had_nl {
                                        out.write_all(b"\n")?;
                                    } else {
                                        unterminated_out = true;
                                    }
                                    Ok(())
                                })();
                                if let Err(e) = res {
                                    return Some(Err(sed_write_error(e)));
                                }
                            }
                            if !quiet {
                                let res = (|| -> std::io::Result<()> {
                                    if unterminated_out {
                                        out.write_all(b"\n")?;
                                        unterminated_out = false;
                                    }
                                    out.write_all(final_bytes)?;
                                    if had_nl {
                                        out.write_all(b"\n")?;
                                    } else {
                                        unterminated_out = true;
                                    }
                                    Ok(())
                                })();
                                if let Err(e) = res {
                                    return Some(Err(sed_write_error(e)));
                                }
                            }
                        }
                    }
                }
                return Some(match out.flush() {
                    Ok(()) => Ok(if had_read_err { 2 } else { 0 }),
                    Err(e) if is_broken_pipe(&e) => Ok(141),
                    Err(e) => Err(sed_write_error(e)),
                });
            }
        }
    }

    // Whole-chunk 256 KiB ping-pong pipeline for chained unconditional `s/.../.../` commands
    // (literal `/g` or first, ASCII `[...]+`, chunk-safe simple regex, and single fixed-capture
    // regex such as `sed -E -e 's/cat_([0-9]+)/C\1/' -e 's/TAG_([0-9]+)/T\1/'`).
    // Cuts strictly on `\n` (or EOF) and requires replacements to contain no `\n` so line
    // boundaries stay invariant across all steps.
    enum MultiChunkStep<'a> {
        LitGlobal(memchr::memmem::Finder<'a>, &'a [u8], &'a [u8]),
        LitFirst(memchr::memmem::Finder<'a>, &'a [u8], &'a [u8]),
        AsciiClassPlus(Box<[bool; 256]>, &'a [u8], bool),
        PrefixClassCap(memchr::memmem::Finder<'a>, usize, Box<[bool; 256]>, &'a [u8], &'a [SubstRepl], bool),
        TwoClassDelimCap(Box<[bool; 256]>, u8, Box<[bool; 256]>, &'a [SubstRepl], bool),
        SimpleRe(&'a FastRegex, &'a [u8], bool),
        FixedCap(&'a FastRegex, &'a [SubstRepl], usize, usize, bool),
    }
    let multi_steps: Option<(Vec<MultiChunkStep<'_>>, bool)> = if !quiet {
        let mut steps = Vec::with_capacity(cmds.len());
        let mut has_re = false;
        let mut ok = true;
        for c in cmds {
            if let Action::Subst(sc) = &c.action {
                let fast = match sc.re.as_ref().unwrap() {
                    SedRegex::Fast(f) => f,
                    _ => unreachable!(),
                };
                if !sc.print && sc.nth <= 1 {
                    if let Some(rep) = sc.simple_repl.as_deref().filter(|r| !r.contains(&b'\n')) {
                        if is_plain_lit_pat(fast) {
                            let f = memchr::memmem::Finder::new(fast.raw_pat.as_bytes());
                            if sc.global {
                                steps.push(MultiChunkStep::LitGlobal(f, fast.raw_pat.as_bytes(), rep));
                            } else {
                                steps.push(MultiChunkStep::LitFirst(f, fast.raw_pat.as_bytes(), rep));
                            }
                            continue;
                        }
                        if is_re_chunk_safe(fast) {
                            if let Some(mut lut) = parse_sed_ascii_class_plus(&fast.raw_pat, fast.icase) {
                                lut[b'\n' as usize] = false;
                                steps.push(MultiChunkStep::AsciiClassPlus(lut, rep, sc.global));
                            } else {
                                has_re = true;
                                steps.push(MultiChunkStep::SimpleRe(fast, rep, sc.global));
                            }
                            continue;
                        }
                    } else if is_re_chunk_safe(fast)
                        && !sc.repl.iter().any(|p| matches!(p, SubstRepl::Lit(b) if b.contains(&b'\n')))
                    {
                        if let Some((pre, lut, suf)) = parse_sed_prefix_class_cap(fast, &sc.repl) {
                            if lut[0x80] {
                                has_re = true;
                            }
                            steps.push(MultiChunkStep::PrefixClassCap(
                                memchr::memmem::Finder::new(pre),
                                pre.len(),
                                lut,
                                suf,
                                &sc.repl,
                                sc.global,
                            ));
                            continue;
                        }
                        if let Some((lut1, mid, lut2)) = parse_sed_two_class_delim_cap(fast, &sc.repl) {
                            if !lut1[0x80] && !lut2[0x80] {
                                steps.push(MultiChunkStep::TwoClassDelimCap(
                                    lut1,
                                    mid,
                                    lut2,
                                    &sc.repl,
                                    sc.global,
                                ));
                                continue;
                            }
                        }
                        if let Some((pre, suf)) = single_fixed_capture_offsets(fast, &sc.repl) {
                            has_re = true;
                            steps.push(MultiChunkStep::FixedCap(fast, &sc.repl, pre, suf, sc.global));
                            continue;
                        }
                    }
                }
            }
            ok = false;
            break;
        }
        if ok { Some((steps, has_re)) } else { None }
    } else {
        None
    };

    if let Some((ref steps, has_re)) = multi_steps {
        if line_buf.len() < 256 * 1024 {
            line_buf.resize(256 * 1024, 0);
        }
        let mut buf_a: Vec<u8> = Vec::with_capacity(256 * 1024);
        let mut buf_b: Vec<u8> = Vec::with_capacity(256 * 1024);
        let mut unterminated_out = false;
        #[derive(Clone, Copy)]
        enum ChunkBuf { In, A, B }

        for entry in files {
            let mut raw_rd: File = match entry {
                None => match stdin.take() {
                    Some(f) => f,
                    None => continue,
                },
                Some(p) => match sed_open_file(p) {
                    Ok(f) => f,
                    Err((true, msg)) => {
                        let _ = out.flush();
                        return Some(Err(msg));
                    }
                    Err((false, msg)) => {
                        if abort_on_read_err {
                            return Some(Err(msg));
                        }
                        io.errf(format_args!("sed: {}\n", msg));
                        had_read_err = true;
                        continue;
                    }
                },
            };
            let mut valid = 0usize;
            let mut eof = false;
            while !eof || valid > 0 {
                while !eof && valid < line_buf.len() {
                    match raw_rd.read(&mut line_buf[valid..]) {
                        Ok(0) => eof = true,
                        Ok(n) => valid += n,
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(e) => return Some(Err(sed_read_error(e))),
                    }
                }
                if valid == 0 {
                    break;
                }
                let cut = if eof {
                    valid
                } else if let Some(nl) = memchr::memrchr(b'\n', &line_buf[..valid]) {
                    nl + 1
                } else {
                    0
                };
                if cut == 0 {
                    line_buf.resize(line_buf.len() * 2, 0);
                    continue;
                }
                if unterminated_out {
                    if let Err(e) = out.write_all(b"\n") {
                        return Some(Err(sed_write_error(e)));
                    }
                    unterminated_out = false;
                }
                let mut cur_buf = ChunkBuf::In;
                let mut cur_utf8 = !has_re || line_buf[..cut].is_ascii() || std::str::from_utf8(&line_buf[..cut]).is_ok();
                for step in steps {
                    let (src, dst, next_buf): (&[u8], &mut Vec<u8>, ChunkBuf) = match cur_buf {
                        ChunkBuf::In => (&line_buf[..cut], &mut buf_a, ChunkBuf::A),
                        ChunkBuf::A => (&buf_a, &mut buf_b, ChunkBuf::B),
                        ChunkBuf::B => (&buf_b, &mut buf_a, ChunkBuf::A),
                    };
                    let mut changed = false;
                    match step {
                        MultiChunkStep::LitGlobal(finder, pat_b, rep) => {
                            if let Some(first) = finder.find(src) {
                                dst.clear();
                                dst.extend_from_slice(&src[..first]);
                                dst.extend_from_slice(rep);
                                let base = first + pat_b.len();
                                let mut last = base;
                                for rel in finder.find_iter(&src[base..]) {
                                    let pos = base + rel;
                                    dst.extend_from_slice(&src[last..pos]);
                                    dst.extend_from_slice(rep);
                                    last = pos + pat_b.len();
                                }
                                dst.extend_from_slice(&src[last..]);
                                changed = true;
                            }
                        }
                        MultiChunkStep::LitFirst(finder, pat_b, rep) => {
                            let mut write_pos = 0usize;
                            let mut search_pos = 0usize;
                            while search_pos < src.len() {
                                let Some(rel) = finder.find(&src[search_pos..]) else { break };
                                let pos = search_pos + rel;
                                if !changed {
                                    dst.clear();
                                    changed = true;
                                }
                                dst.extend_from_slice(&src[write_pos..pos]);
                                dst.extend_from_slice(rep);
                                write_pos = pos + pat_b.len();
                                search_pos = match memchr::memchr(b'\n', &src[write_pos..]) {
                                    Some(r) => write_pos + r + 1,
                                    None => break,
                                };
                            }
                            if changed {
                                dst.extend_from_slice(&src[write_pos..]);
                            }
                        }
                        MultiChunkStep::AsciiClassPlus(lut, rep, global) => {
                            let mut write_pos = 0usize;
                            let mut i = 0usize;
                            while i < src.len() {
                                while i < src.len() && !lut[src[i] as usize] {
                                    i += 1;
                                }
                                if i >= src.len() {
                                    break;
                                }
                                let ms = i;
                                i += 1;
                                while i < src.len() && lut[src[i] as usize] {
                                    i += 1;
                                }
                                if !changed {
                                    dst.clear();
                                    changed = true;
                                }
                                dst.extend_from_slice(&src[write_pos..ms]);
                                dst.extend_from_slice(rep);
                                write_pos = i;
                                if !*global {
                                    match memchr::memchr(b'\n', &src[i..]) {
                                        Some(r) => i += r + 1,
                                        None => break,
                                    }
                                }
                            }
                            if changed {
                                dst.extend_from_slice(&src[write_pos..]);
                            }
                        }
                        MultiChunkStep::PrefixClassCap(finder, pre_len, lut, suf, repl, global) => {
                            changed = subst_prefix_class_cap_chunk(
                                src, finder, *pre_len, lut, suf, repl, *global, dst,
                            );
                        }
                        MultiChunkStep::TwoClassDelimCap(lut1, mid, lut2, repl, global) => {
                            changed = subst_two_class_delim_cap_chunk(
                                src, lut1, *mid, lut2, repl, *global, dst,
                            );
                        }
                        MultiChunkStep::SimpleRe(fast, rep, global) => {
                            if cur_utf8 {
                                let mut write_pos = 0usize;
                                let mut search_pos = 0usize;
                                while search_pos < src.len() {
                                    let Some(m) = fast.utf8.find_at(src, search_pos) else { break };
                                    if !changed {
                                        dst.clear();
                                        changed = true;
                                    }
                                    dst.extend_from_slice(&src[write_pos..m.start()]);
                                    dst.extend_from_slice(rep);
                                    write_pos = m.end();
                                    search_pos = if *global {
                                        m.end()
                                    } else {
                                        match memchr::memchr(b'\n', &src[m.end()..]) {
                                            Some(r) => m.end() + r + 1,
                                            None => break,
                                        }
                                    };
                                }
                                if changed {
                                    dst.extend_from_slice(&src[write_pos..]);
                                }
                            } else {
                                dst.clear();
                                let mut start = 0usize;
                                while start < src.len() {
                                    let (line, has_nl, next_start) = match memchr::memchr(b'\n', &src[start..]) {
                                        Some(r) => (&src[start..start + r], true, start + r + 1),
                                        None => (&src[start..], false, src.len()),
                                    };
                                    let re = &fast.utf8;
                                    let mut lp = 0usize;
                                    let mut sp = 0usize;
                                    while sp <= line.len() {
                                        let Some(m) = re.find_at(line, sp) else { break };
                                        dst.extend_from_slice(&line[lp..m.start()]);
                                        dst.extend_from_slice(rep);
                                        lp = m.end();
                                        if !*global {
                                            break;
                                        }
                                        sp = m.end();
                                    }
                                    dst.extend_from_slice(&line[lp..]);
                                    if has_nl {
                                        dst.push(b'\n');
                                    }
                                    start = next_start;
                                }
                                changed = true;
                            }
                        }
                        MultiChunkStep::FixedCap(fast, repl, pre, suf, global) => {
                            if cur_utf8 {
                                let mut write_pos = 0usize;
                                let mut search_pos = 0usize;
                                while search_pos < src.len() {
                                    let Some(m) = fast.utf8.find_at(src, search_pos) else { break };
                                    if !changed {
                                        dst.clear();
                                        changed = true;
                                    }
                                    dst.extend_from_slice(&src[write_pos..m.start()]);
                                    push_repl_fixed_cap(repl, src, m.start(), m.end(), *pre, *suf, dst);
                                    write_pos = m.end();
                                    search_pos = if *global {
                                        m.end()
                                    } else {
                                        match memchr::memchr(b'\n', &src[m.end()..]) {
                                            Some(r) => m.end() + r + 1,
                                            None => break,
                                        }
                                    };
                                }
                                if changed {
                                    dst.extend_from_slice(&src[write_pos..]);
                                }
                            } else {
                                dst.clear();
                                let mut start = 0usize;
                                while start < src.len() {
                                    let (line, has_nl, next_start) = match memchr::memchr(b'\n', &src[start..]) {
                                        Some(r) => (&src[start..start + r], true, start + r + 1),
                                        None => (&src[start..], false, src.len()),
                                    };
                                    let re = &fast.utf8;
                                    let mut lp = 0usize;
                                    let mut sp = 0usize;
                                    while sp <= line.len() {
                                        let Some(m) = re.find_at(line, sp) else { break };
                                        dst.extend_from_slice(&line[lp..m.start()]);
                                        push_repl_fixed_cap(repl, line, m.start(), m.end(), *pre, *suf, dst);
                                        lp = m.end();
                                        if !*global {
                                            break;
                                        }
                                        sp = m.end();
                                    }
                                    dst.extend_from_slice(&line[lp..]);
                                    if has_nl {
                                        dst.push(b'\n');
                                    }
                                    start = next_start;
                                }
                                changed = true;
                            }
                        }
                    }
                    if changed {
                        cur_buf = next_buf;
                        if has_re && cur_utf8 {
                            let check_slice = match cur_buf {
                                ChunkBuf::In => &line_buf[..cut],
                                ChunkBuf::A => &buf_a,
                                ChunkBuf::B => &buf_b,
                            };
                            cur_utf8 = check_slice.is_ascii() || std::str::from_utf8(check_slice).is_ok();
                        }
                    }
                }
                let final_chunk: &[u8] = match cur_buf {
                    ChunkBuf::In => &line_buf[..cut],
                    ChunkBuf::A => &buf_a,
                    ChunkBuf::B => &buf_b,
                };
                if let Err(e) = out.write_all(final_chunk) {
                    return Some(Err(sed_write_error(e)));
                }
                if eof && cut == valid {
                    unterminated_out = line_buf[..cut].last().copied().is_some_and(|b| b != b'\n');
                }
                if cut < valid {
                    line_buf.copy_within(cut..valid, 0);
                }
                valid -= cut;
            }
        }
        return Some(match out.flush() {
            Ok(()) => Ok(if had_read_err { 2 } else { 0 }),
            Err(e) if is_broken_pipe(&e) => Ok(141),
            Err(e) => Err(sed_write_error(e)),
        });
    }

    // Zero-allocation line-by-line ping-pong fast path for multi-command `s/.../.../` scripts
    // (covers regexes, `-n`, `p`, `nth`, `!global`, `\1`/`&`, and `\u`/`\U`/`\l`/`\L`/`\E`).
    {
        struct MultiStep<'a> {
            sc: &'a SubstCmd,
            fast: &'a FastRegex,
            lit: Option<(memchr::memmem::Finder<'a>, &'a [u8])>,
            fixed_cap: Option<(usize, usize)>,
            utf8_locs: CaptureLocations,
        }
        let mut steps: Vec<MultiStep<'_>> = Vec::with_capacity(cmds.len());
        for c in cmds {
            if let Action::Subst(sc) = &c.action {
                let fast = match sc.re.as_ref().unwrap() {
                    SedRegex::Fast(f) => f,
                    _ => unreachable!(),
                };
                let lit = if !fast.icase
                    && !fast.raw_pat.is_empty()
                    && !fast.raw_pat.as_bytes().iter().any(|&b| b == b'\n' || b"^$.[]|()*+?{}\\".contains(&b))
                {
                    Some((memchr::memmem::Finder::new(fast.raw_pat.as_bytes()), fast.raw_pat.as_bytes()))
                } else {
                    None
                };
                let fixed_cap = if sc.simple_repl.is_none() {
                    single_fixed_capture_offsets(fast, &sc.repl)
                } else {
                    None
                };
                let utf8_locs = fast.utf8.capture_locations();
                steps.push(MultiStep { sc, fast, lit, fixed_cap, utf8_locs });
            }
        }
        #[derive(Clone, Copy)]
        enum LineBuf { In, Pat, Scratch }
        if line_buf.len() < 256 * 1024 {
            line_buf.resize(256 * 1024, 0);
        }
        let mut pat = Vec::with_capacity(4096);
        let mut scratch = Vec::with_capacity(4096);
        let mut out_batch = Vec::with_capacity(68 * 1024);
        let mut unterminated = false;

        for entry in files {
            let mut raw_rd: File = match entry {
                None => match stdin.take() {
                    Some(f) => f,
                    None => continue,
                },
                Some(p) => match sed_open_file(p) {
                    Ok(f) => f,
                    Err((true, msg)) => {
                        if !out_batch.is_empty() {
                            let _ = out.write_all(&out_batch);
                        }
                        let _ = out.flush();
                        return Some(Err(msg));
                    }
                    Err((false, msg)) => {
                        if abort_on_read_err {
                            return Some(Err(msg));
                        }
                        io.errf(format_args!("sed: {}\n", msg));
                        had_read_err = true;
                        continue;
                    }
                },
            };
            let mut valid = 0usize;
            let mut eof = false;
            while !eof || valid > 0 {
                while !eof && valid < line_buf.len() {
                    match raw_rd.read(&mut line_buf[valid..]) {
                        Ok(0) => eof = true,
                        Ok(n) => valid += n,
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(e) => return Some(Err(sed_read_error(e))),
                    }
                }
                if valid == 0 {
                    break;
                }
                let cut = if eof {
                    valid
                } else if let Some(nl) = memchr::memrchr(b'\n', &line_buf[..valid]) {
                    nl + 1
                } else {
                    0
                };
                if cut == 0 {
                    line_buf.resize(line_buf.len() * 2, 0);
                    continue;
                }
                let chunk = &line_buf[..cut];
                let mut lstart = 0usize;
                while lstart < chunk.len() {
                    let (raw_line, had_nl, next_lstart) = match memchr::memchr(b'\n', &chunk[lstart..]) {
                        Some(rel) => (&chunk[lstart..lstart + rel], true, lstart + rel + 1),
                        None => (&chunk[lstart..], false, chunk.len()),
                    };
                    lstart = next_lstart;
                    let mut cur_buf = LineBuf::In;
                    for step in &mut steps {
                        let (src, dst, next_buf): (&[u8], &mut Vec<u8>, LineBuf) = match cur_buf {
                            LineBuf::In => (raw_line, &mut pat, LineBuf::Pat),
                            LineBuf::Pat => (pat.as_slice(), &mut scratch, LineBuf::Scratch),
                            LineBuf::Scratch => (scratch.as_slice(), &mut pat, LineBuf::Pat),
                        };
                        let sc = step.sc;
                        let want_nth = if sc.nth > 0 { sc.nth } else { 1 };
                        let did = if let (Some((ref finder, pat_b)), Some(rep)) = (&step.lit, sc.simple_repl.as_deref()) {
                            let mut idx = 0usize;
                            let mut write_pos = 0usize;
                            let mut search_pos = 0usize;
                            let mut changed = false;
                            while let Some(rel) = finder.find(&src[search_pos..]) {
                                let ms = search_pos + rel;
                                let me = ms + pat_b.len();
                                idx += 1;
                                if idx == want_nth || (sc.global && idx >= want_nth) {
                                    if !changed {
                                        dst.clear();
                                        changed = true;
                                    }
                                    dst.extend_from_slice(&src[write_pos..ms]);
                                    dst.extend_from_slice(rep);
                                    write_pos = me;
                                    if !sc.global {
                                        break;
                                    }
                                }
                                search_pos = me;
                            }
                            if changed {
                                dst.extend_from_slice(&src[write_pos..]);
                            }
                            changed
                        } else if let Some(rep) = sc.simple_repl.as_deref() {
                            let re = &step.fast.utf8;
                            if let Some(first_m) = re.find(src) {
                                let mut m = first_m;
                                let mut write_pos = 0usize;
                                let mut prev_match_end = 0usize;
                                let mut idx = 0usize;
                                let mut changed = false;
                                let mut prev_nonempty = false;
                                loop {
                                    let ms = m.start();
                                    let me = m.end();
                                    let skip_empty = ms == me && prev_nonempty && ms == prev_match_end;
                                    if !skip_empty {
                                        idx += 1;
                                        prev_nonempty = me > ms;
                                        prev_match_end = me;
                                        if idx == want_nth || (sc.global && idx >= want_nth) {
                                            if !changed {
                                                dst.clear();
                                                changed = true;
                                            }
                                            dst.extend_from_slice(&src[write_pos..ms]);
                                            dst.extend_from_slice(rep);
                                            write_pos = me;
                                            if !sc.global {
                                                break;
                                            }
                                        }
                                    }
                                    let next_pos = if ms == me {
                                        match advance_after_empty(src, me, step.fast.wide_empty) {
                                            Some(np) => np,
                                            None => break,
                                        }
                                    } else {
                                        me
                                    };
                                    if next_pos > src.len() {
                                        break;
                                    }
                                    match re.find_at(src, next_pos) {
                                        Some(nm) => m = nm,
                                        None => break,
                                    }
                                }
                                if changed {
                                    dst.extend_from_slice(&src[write_pos..]);
                                }
                                changed
                            } else {
                                false
                            }
                        } else if let Some((pre, suf)) = step.fixed_cap {
                            let re = &step.fast.utf8;
                            if let Some(first_m) = re.find(src) {
                                let mut m = first_m;
                                let mut write_pos = 0usize;
                                let mut prev_match_end = 0usize;
                                let mut idx = 0usize;
                                let mut changed = false;
                                let mut prev_nonempty = false;
                                loop {
                                    let ms = m.start();
                                    let me = m.end();
                                    let skip_empty = ms == me && prev_nonempty && ms == prev_match_end;
                                    if !skip_empty {
                                        idx += 1;
                                        prev_nonempty = me > ms;
                                        prev_match_end = me;
                                        if idx == want_nth || (sc.global && idx >= want_nth) {
                                            if !changed {
                                                dst.clear();
                                                changed = true;
                                            }
                                            dst.extend_from_slice(&src[write_pos..ms]);
                                            push_repl_fixed_cap(&sc.repl, src, ms, me, pre, suf, dst);
                                            write_pos = me;
                                            if !sc.global {
                                                break;
                                            }
                                        }
                                    }
                                    let next_pos = if ms == me {
                                        match advance_after_empty(src, me, step.fast.wide_empty) {
                                            Some(np) => np,
                                            None => break,
                                        }
                                    } else {
                                        me
                                    };
                                    if next_pos > src.len() {
                                        break;
                                    }
                                    match re.find_at(src, next_pos) {
                                        Some(nm) => m = nm,
                                        None => break,
                                    }
                                }
                                if changed {
                                    dst.extend_from_slice(&src[write_pos..]);
                                }
                                changed
                            } else {
                                false
                            }
                        } else {
                            let (re, locs) = (&step.fast.utf8, &mut step.utf8_locs);
                            if let Some(first_m) = re.captures_read(locs, src) {
                                let mut m = first_m;
                                let mut write_pos = 0usize;
                                let mut prev_match_end = 0usize;
                                let mut idx = 0usize;
                                let mut changed = false;
                                let mut prev_nonempty = false;
                                loop {
                                    let ms = m.start();
                                    let me = m.end();
                                    let skip_empty = ms == me && prev_nonempty && ms == prev_match_end;
                                    if !skip_empty {
                                        idx += 1;
                                        prev_nonempty = me > ms;
                                        prev_match_end = me;
                                        if idx == want_nth || (sc.global && idx >= want_nth) {
                                            if !changed {
                                                dst.clear();
                                                changed = true;
                                            }
                                            dst.extend_from_slice(&src[write_pos..ms]);
                                            push_repl_locs(&sc.repl, locs, src, dst);
                                            write_pos = me;
                                            if !sc.global {
                                                break;
                                            }
                                        }
                                    }
                                    let next_pos = if ms == me {
                                        match advance_after_empty(src, me, step.fast.wide_empty) {
                                            Some(np) => np,
                                            None => break,
                                        }
                                    } else {
                                        me
                                    };
                                    if next_pos > src.len() {
                                        break;
                                    }
                                    match re.captures_read_at(locs, src, next_pos) {
                                        Some(nm) => m = nm,
                                        None => break,
                                    }
                                }
                                if changed {
                                    dst.extend_from_slice(&src[write_pos..]);
                                }
                                changed
                            } else {
                                false
                            }
                        };
                        if did {
                            cur_buf = next_buf;
                            if sc.print {
                                let out_b: &[u8] = match cur_buf {
                                    LineBuf::In => raw_line,
                                    LineBuf::Pat => pat.as_slice(),
                                    LineBuf::Scratch => scratch.as_slice(),
                                };
                                if unterminated {
                                    out_batch.push(b'\n');
                                    unterminated = false;
                                }
                                out_batch.extend_from_slice(out_b);
                                if had_nl {
                                    out_batch.push(b'\n');
                                } else {
                                    unterminated = true;
                                }
                            }
                        }
                    }
                    if !quiet {
                        let out_b: &[u8] = match cur_buf {
                            LineBuf::In => raw_line,
                            LineBuf::Pat => pat.as_slice(),
                            LineBuf::Scratch => scratch.as_slice(),
                        };
                        if unterminated {
                            out_batch.push(b'\n');
                            unterminated = false;
                        }
                        out_batch.extend_from_slice(out_b);
                        if had_nl {
                            out_batch.push(b'\n');
                        } else {
                            unterminated = true;
                        }
                    }
                    if out_batch.len() >= 64 * 1024 {
                        if let Err(e) = out.write_all(&out_batch) {
                            return Some(Err(sed_write_error(e)));
                        }
                        out_batch.clear();
                    }
                }
                if cut < valid {
                    line_buf.copy_within(cut..valid, 0);
                }
                valid -= cut;
            }
        }
        if !out_batch.is_empty() {
            if let Err(e) = out.write_all(&out_batch) {
                return Some(Err(sed_write_error(e)));
            }
        }
        Some(match out.flush() {
            Ok(()) => Ok(if had_read_err { 2 } else { 0 }),
            Err(e) if is_broken_pipe(&e) => Ok(141),
            Err(e) => Err(sed_write_error(e)),
        })
    }
}

/// Fast path for `sed -n 'A,Bp'` / `'Np'` / `'A,+Np'` / `'A,$p'` (single Print command,
/// newline-delimited, no negation). Scans 128 KiB chunks with SIMD `memchr`, writes matching
/// ranges in bulk. Without an explicit quit, still check the remaining input for errors.
fn try_fast_range_print(
    cmds: &[Cmd],
    quiet: bool,
    sep: u8,
    files: &[Option<PathBuf>],
    stdin: Option<File>,
    out: &mut dyn Write,
    io: &Io,
    abort_on_read_err: bool,
) -> Option<Result<i32, String>> {
    if !quiet || sep != b'\n' || !(cmds.len() == 1 || cmds.len() == 2) {
        return None;
    }
    let c = &cmds[0];
    if c.addr.negate || !matches!(c.action, Action::Print) {
        return None;
    }
    let (start_line, end_line) = match (&c.addr.start, &c.addr.end) {
        (Some(Addr::Line(a)), None) if *a >= 1 => (*a, *a),
        (Some(Addr::Line(a)), Some(AddrEnd::Addr(Addr::Line(b)))) if *a >= 1 => (*a, (*b).max(*a)),
        (Some(Addr::Line(a)), Some(AddrEnd::RelLines(n))) if *a >= 1 => (*a, a.saturating_add(*n)),
        (Some(Addr::Line(a)), Some(AddrEnd::Addr(Addr::Last))) if *a >= 1 => (*a, usize::MAX),
        _ => return None,
    };
    // Optional second command: `sed -n 'A,Bp;Cq'` / `sed -n 'A,Bp;CQ'` early-quit after range.
    let quit_spec = if cmds.len() == 2 {
        let q = &cmds[1];
        if q.addr.negate || q.addr.end.is_some() {
            return None;
        }
        let (code, print) = match q.action {
            Action::Quit(code, print) => (code, print),
            _ => return None,
        };
        match q.addr.start {
            Some(Addr::Line(ql)) if ql >= end_line => Some((ql, code, print)),
            _ => return None,
        }
    } else {
        None
    };

    // The interpreter accounts for both read-ahead and lookahead on shared stdin.
    if quit_spec.is_some() && stdin.as_ref().is_some_and(|f| f.metadata().is_ok_and(|m| m.is_file())) {
        return None;
    }
    let mut stdin = stdin;
    let mut buf = vec![0u8; 128 * 1024];
    let mut cur_line: usize = 1;
    let mut unterminated_out = false;
    let mut had_read_err = false;
    let mut quit_exit: Option<i32> = None;

    'all_files: for entry in files {
        let (mut rd, is_file): (File, bool) = match entry {
            None => match stdin.take() {
                Some(f) => (f, false),
                None => continue,
            },
            Some(p) => match sed_open_file(p) {
                Ok(f) => (f, true),
                Err((true, msg)) => {
                    let _ = out.flush();
                    return Some(Err(msg));
                }
                Err((false, msg)) => {
                    if abort_on_read_err {
                        return Some(Err(msg));
                    }
                    io.errf(format_args!("sed: {}\n", msg));
                    had_read_err = true;
                    continue;
                }
            },
        };
        let mut line_has_bytes = false;
        loop {
            let n = match rd.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Some(Err(sed_read_error(e))),
            };
            if cur_line > end_line {
                if let Some((qline, qcode, _)) = quit_spec {
                    if cur_line >= qline {
                        quit_exit = Some(qcode);
                        break 'all_files;
                    }
                    for rel in memchr::memchr_iter(b'\n', &buf[..n]) {
                        cur_line += 1;
                        if cur_line >= qline && (rel + 1 < n || qline < cur_line) {
                            quit_exit = Some(qcode);
                            break 'all_files;
                        }
                    }
                    line_has_bytes = buf[n - 1] != b'\n';
                    continue;
                }
                // Draining stdin to EOF to match GNU sed without `q`.
                continue;
            }
            let mut pos = 0usize;
            if cur_line < start_line {
                for rel in memchr::memchr_iter(b'\n', &buf[..n]) {
                    cur_line += 1;
                    pos = rel + 1;
                    if cur_line == start_line {
                        break;
                    }
                }
                if cur_line < start_line {
                    line_has_bytes = pos < n;
                    continue;
                }
                if pos >= n {
                    line_has_bytes = false;
                    continue;
                }
            }
            // Now cur_line is in start_line..=end_line and pos < n.
            if unterminated_out {
                if let Err(e) = out.write_all(b"\n") {
                    return Some(Err(sed_write_error(e)));
                }
                unterminated_out = false;
            }
            let emit_start = pos;
            // Count whole blocks in bulk. Only the block containing the end
            // of the range needs the byte offset of a particular newline.
            let chunk = &buf[emit_start..n];
            let remaining = end_line - cur_line;
            let lines = memchr::memchr_iter(b'\n', chunk).count();
            let hit_end = lines > remaining;
            let emit_end = if hit_end {
                cur_line = end_line + 1;
                emit_start + memchr::memchr_iter(b'\n', chunk).nth(remaining).unwrap() + 1
            } else {
                cur_line += lines;
                n
            };
            if let Err(e) = out.write_all(&buf[emit_start..emit_end]) {
                return Some(Err(sed_write_error(e)));
            }
            if hit_end {
                line_has_bytes = false;
                if let Some((qline, qcode, _)) = quit_spec {
                    if qline == end_line {
                        quit_exit = Some(qcode);
                        break 'all_files;
                    }
                    if qcode == 0 && is_file && files.len() == 1 {
                        break 'all_files;
                    }
                    if emit_end < n {
                        if cur_line >= qline {
                            quit_exit = Some(qcode);
                            break 'all_files;
                        }
                        for rel in memchr::memchr_iter(b'\n', &buf[emit_end..n]) {
                            cur_line += 1;
                            if cur_line >= qline && emit_end + rel + 1 < n {
                                quit_exit = Some(qcode);
                                break 'all_files;
                            }
                        }
                        line_has_bytes = buf[n - 1] != b'\n';
                    }
                }
            } else {
                line_has_bytes = buf[n - 1] != b'\n';
            }
        }
        if line_has_bytes {
            if cur_line >= start_line && cur_line <= end_line {
                unterminated_out = true;
            }
            if let Some((qline, qcode, _)) = quit_spec {
                if cur_line >= qline {
                    quit_exit = Some(qcode);
                    break 'all_files;
                }
            }
            cur_line += 1;
        }
    }

    // Like the interpreter, q finishes a pending line even under -n.
    // Neither Q nor reaching EOF before the quit address does so.
    if unterminated_out && quit_exit.is_some() && matches!(quit_spec, Some((_, _, true))) {
        if let Err(e) = out.write_all(b"\n") { return Some(Err(sed_write_error(e))); }
    }
    Some(match out.flush() {
        Ok(()) => Ok(if let Some(qc) = quit_exit {
            qc
        } else if had_read_err {
            2
        } else {
            0
        }),
        Err(e) if is_broken_pipe(&e) => Ok(141),
        Err(e) => Err(sed_write_error(e)),
    })
}

/// Fast SIMD chunk-skipping path for `sed 'A,Bd'`, `sed 'Nd'`, `sed 'A,+Nd'`, `sed 'A,$d'`.
#[allow(clippy::too_many_arguments)]
fn try_fast_range_delete(
    cmds: &[Cmd],
    quiet: bool,
    sep: u8,
    files: &[Option<PathBuf>],
    stdin: Option<File>,
    out: &mut dyn Write,
    io: &Io,
    abort_on_read_err: bool,
) -> Option<Result<i32, String>> {
    if quiet || sep != b'\n' || cmds.len() != 1 {
        return None;
    }
    let c = &cmds[0];
    if c.addr.negate || !matches!(c.action, Action::Delete) {
        return None;
    }
    let (start_line, end_line) = match (&c.addr.start, &c.addr.end) {
        (Some(Addr::Line(a)), None) if *a >= 1 => (*a, *a),
        (Some(Addr::Line(a)), Some(AddrEnd::Addr(Addr::Line(b)))) if *a >= 1 => (*a, (*b).max(*a)),
        (Some(Addr::Line(a)), Some(AddrEnd::RelLines(n))) if *a >= 1 => (*a, a.saturating_add(*n)),
        (Some(Addr::Line(a)), Some(AddrEnd::Addr(Addr::Last))) if *a >= 1 => (*a, usize::MAX),
        _ => return None,
    };

    let mut stdin = stdin;
    let mut buf = vec![0u8; 256 * 1024];
    let mut cur_line: usize = 1;
    let mut unterminated_out = false;
    let mut had_read_err = false;

    for entry in files {
        let (mut rd, is_file): (File, bool) = match entry {
            None => match stdin.take() {
                Some(f) => (f, false),
                None => continue,
            },
            Some(p) => match sed_open_file(p) {
                Ok(f) => (f, true),
                Err((true, msg)) => {
                    let _ = out.flush();
                    return Some(Err(msg));
                }
                Err((false, msg)) => {
                    if abort_on_read_err {
                        return Some(Err(msg));
                    }
                    io.errf(format_args!("sed: {}\n", msg));
                    had_read_err = true;
                    continue;
                }
            },
        };
        if end_line == usize::MAX && cur_line >= start_line && is_file {
            continue;
        }
        let mut line_has_bytes = false;
        let mut last_emitted_unterm = false;
        loop {
            let n = match rd.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Some(Err(sed_read_error(e))),
            };
            if cur_line > end_line {
                // Past deleted range: copy raw chunks straight to output without scanning newlines.
                if unterminated_out {
                    if let Err(e) = out.write_all(b"\n") {
                        return Some(Err(sed_write_error(e)));
                    }
                    unterminated_out = false;
                }
                if let Err(e) = out.write_all(&buf[..n]) {
                    return Some(Err(sed_write_error(e)));
                }
                last_emitted_unterm = buf[n - 1] != b'\n';
                line_has_bytes = last_emitted_unterm;
                continue;
            }
            if end_line == usize::MAX && cur_line >= start_line {
                // Draining stdin for `A,$d`
                continue;
            }
            let mut pos = 0usize;
            if cur_line < start_line {
                let mut emit_end = n;
                for rel in memchr::memchr_iter(b'\n', &buf[..n]) {
                    cur_line += 1;
                    if cur_line == start_line {
                        emit_end = rel + 1;
                        break;
                    }
                }
                if emit_end > 0 {
                    if unterminated_out {
                        if let Err(e) = out.write_all(b"\n") {
                            return Some(Err(sed_write_error(e)));
                        }
                        unterminated_out = false;
                    }
                    if let Err(e) = out.write_all(&buf[..emit_end]) {
                        return Some(Err(sed_write_error(e)));
                    }
                    last_emitted_unterm = buf[emit_end - 1] != b'\n';
                }
                pos = emit_end;
                if cur_line < start_line {
                    line_has_bytes = pos < n || last_emitted_unterm;
                    continue;
                }
                if pos >= n {
                    line_has_bytes = false;
                    continue;
                }
            }
            // Now cur_line is in start_line..=end_line and pos < n.
            if end_line == usize::MAX {
                line_has_bytes = false;
                last_emitted_unterm = false;
                if is_file {
                    break;
                }
                continue;
            }
            let mut skip_end = n;
            for rel in memchr::memchr_iter(b'\n', &buf[pos..n]) {
                cur_line += 1;
                if cur_line > end_line {
                    skip_end = pos + rel + 1;
                    break;
                }
            }
            if cur_line <= end_line {
                line_has_bytes = buf[n - 1] != b'\n';
                last_emitted_unterm = false;
                continue;
            }
            pos = skip_end;
            if pos < n {
                if unterminated_out {
                    if let Err(e) = out.write_all(b"\n") {
                        return Some(Err(sed_write_error(e)));
                    }
                    unterminated_out = false;
                }
                if let Err(e) = out.write_all(&buf[pos..n]) {
                    return Some(Err(sed_write_error(e)));
                }
                last_emitted_unterm = buf[n - 1] != b'\n';
                line_has_bytes = last_emitted_unterm;
            } else {
                line_has_bytes = false;
                last_emitted_unterm = false;
            }
        }
        if line_has_bytes {
            if last_emitted_unterm && (cur_line < start_line || cur_line > end_line) {
                unterminated_out = true;
            }
            cur_line += 1;
        }
    }

    Some(match out.flush() {
        Ok(()) => Ok(if had_read_err { 2 } else { 0 }),
        Err(e) if is_broken_pipe(&e) => Ok(141),
        Err(e) => Err(sed_write_error(e)),
    })
}

/// Fast path for `sed '/re/d'`, `sed '/re/!d'`, `sed -n '/re/p'`, `sed -n '/re/!p'`
/// (single regex-addressed Delete/Print, newline-delimited). Reuses a single line buffer
/// and uses SIMD `memchr::memmem::Finder` for literal ASCII patterns.
fn try_fast_regex_filter(
    cmds: &[Cmd],
    quiet: bool,
    sep: u8,
    files: &[Option<PathBuf>],
    stdin: Option<File>,
    out: &mut dyn Write,
    io: &Io,
    abort_on_read_err: bool,
) -> Option<Result<i32, String>> {
    if sep != b'\n' || cmds.len() != 1 {
        return None;
    }
    let c = &cmds[0];
    if c.addr.end.is_some() {
        return None;
    }
    let emit_on_match = match (&c.action, quiet) {
        (Action::Delete, false) => c.addr.negate,
        (Action::Print, true) => !c.addr.negate,
        _ => return None,
    };
    let Some(Addr::Regex(Some(SedRegex::Fast(f)))) = &c.addr.start else {
        return None;
    };
    enum FastMatcher<'a> {
        Lit(memchr::memmem::Finder<'a>),
        Re(&'a FastRegex),
    }
    let lit_pat: Option<&str> = if !f.icase && !f.multiline {
        match crate::applets::grep::parse_simple_re(&f.raw_pat) {
            Some(crate::applets::grep::SimpleRe::Contains(s)) if !s.is_empty() && s.is_ascii() => Some(s),
            _ => None,
        }
    } else {
        None
    };
    let matcher = match lit_pat {
        Some(s) => FastMatcher::Lit(memchr::memmem::Finder::new(s.as_bytes())),
        None => FastMatcher::Re(f.as_ref()),
    };

    let mut stdin = stdin;
    let mut line_buf = Vec::with_capacity(4096);
    let mut unterminated_out = false;
    let mut had_read_err = false;

    for entry in files {
        let mut rd: Box<dyn BufRead> = match entry {
            None => match stdin.take() {
                Some(f) => Box::new(BufReader::with_capacity(64 * 1024, f)),
                None => continue,
            },
            Some(p) => match sed_open_file(p) {
                Ok(f) => Box::new(BufReader::with_capacity(64 * 1024, f)),
                Err((true, msg)) => {
                    let _ = out.flush();
                    return Some(Err(msg));
                }
                Err((false, msg)) => {
                    if abort_on_read_err {
                        return Some(Err(msg));
                    }
                    io.errf(format_args!("sed: {}\n", msg));
                    had_read_err = true;
                    continue;
                }
            },
        };
        loop {
            line_buf.clear();
            match rd.read_until(b'\n', &mut line_buf) {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) => return Some(Err(sed_read_error(e))),
            }
            let had_nl = line_buf.last() == Some(&b'\n');
            let sb = if had_nl { &line_buf[..line_buf.len() - 1] } else { &line_buf[..] };
            let matched = match &matcher {
                FastMatcher::Lit(finder) => finder.find(sb).is_some(),
                FastMatcher::Re(re) => re.utf8.is_match(sb),
            };
            if matched == emit_on_match {
                let res = (|| -> std::io::Result<()> {
                    if unterminated_out {
                        out.write_all(b"\n")?;
                        unterminated_out = false;
                    }
                    if had_nl {
                        out.write_all(&line_buf)?;
                    } else {
                        out.write_all(sb)?;
                        unterminated_out = true;
                    }
                    Ok(())
                })();
                if let Err(e) = res {
                    return Some(Err(sed_write_error(e)));
                }
            }
        }
    }
    Some(match out.flush() {
        Ok(()) => Ok(if had_read_err { 2 } else { 0 }),
        Err(e) if is_broken_pipe(&e) => Ok(141),
        Err(e) => Err(sed_write_error(e)),
    })
}

thread_local! {
    static SED_CMD_CACHE: std::cell::RefCell<Vec<((String, SedSyntax), Vec<Cmd>)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

enum SedParseErr {
    Syntax(String, usize),
    MissingLabel(String),
}

fn collect_sed_labels<'a>(cmds: &'a [Cmd], labels: &mut std::collections::HashSet<&'a str>) {
    for c in cmds {
        match &c.action {
            Action::Label(l) => {
                labels.insert(l.as_str());
            }
            Action::Block(inner) => collect_sed_labels(inner, labels),
            _ => {}
        }
    }
}

fn check_sed_branch_labels(cmds: &[Cmd], labels: &std::collections::HashSet<&str>) -> Result<(), String> {
    for c in cmds {
        match &c.action {
            Action::Branch(Some(l)) | Action::BranchIf(Some(l), _) => {
                if !labels.contains(l.as_str()) {
                    return Err(l.clone());
                }
            }
            Action::Block(inner) => check_sed_branch_labels(inner, labels)?,
            _ => {}
        }
    }
    Ok(())
}

fn take_cached_sed_cmds(full_script: &str, syntax: SedSyntax) -> Result<Vec<Cmd>, SedParseErr> {
    let hit = SED_CMD_CACHE.with(|c| {
        let mut v = c.borrow_mut();
        if let Some(pos) = v.iter().position(|((s, key), _)| *key == syntax && s == full_script) {
            Some(v.swap_remove(pos).1)
        } else {
            None
        }
    });
    if let Some(mut cmds) = hit {
        reset_cmds(&mut cmds);
        return Ok(cmds);
    }
    let chars: Vec<char> = full_script.chars().collect();
    let mut pos = 0;
    let cmds = parse_cmds(&chars, &mut pos, syntax, false, 0).map_err(|e| SedParseErr::Syntax(e, pos))?;
    let mut labels = std::collections::HashSet::new();
    collect_sed_labels(&cmds, &mut labels);
    if let Err(missing) = check_sed_branch_labels(&cmds, &labels) {
        return Err(SedParseErr::MissingLabel(missing));
    }
    Ok(cmds)
}

fn return_cached_sed_cmds(full_script: String, syntax: SedSyntax, mut cmds: Vec<Cmd>) {
    if full_script.len() > 4096 {
        return;
    }
    reset_cmds(&mut cmds);
    SED_CMD_CACHE.with(|c| {
        let mut v = c.borrow_mut();
        if v.len() >= 16 {
            v.remove(0);
        }
        v.push(((full_script, syntax), cmds));
    });
}

fn cmds_has_side_io(cmds: &[Cmd]) -> bool {
    for c in cmds {
        match &c.action {
            Action::WriteFile(_)
            | Action::WriteFirst(_)
            | Action::ReadFile(..)
            | Action::ReadLine(_)
            | Action::Exec(_) => return true,
            Action::Subst(sc) if sc.exec || sc.wfile.is_some() => return true,
            Action::Block(inner) if cmds_has_side_io(inner) => return true,
            _ => {}
        }
    }
    false
}

/// Zero-pipe / zero-thread in-memory `sed` for stdin-only `$(echo/printf ... | sed ...)`,
/// reusing compiled regexes/AST via `SED_CMD_CACHE` and avoiding 256 KiB streaming buffers.
/// Returns `None` on `-i`, `-f`, file operands, script file-I/O (`r`/`w`/`e`), or parse/option errors.
pub fn run_in_mem(args: &[String], input: &[u8], c_locale: bool, io: &Io, cwd: PathBuf) -> Option<(Vec<u8>, i32)> {
    let mut quiet = false;
    let mut ere_from = usize::MAX;
    let mut run = SedRun { posixly_correct: std::env::var_os("POSIXLY_CORRECT").is_some(), ..SedRun::default() };
    let mut sep = b'\n';
    let mut scripts: Vec<String> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    let mut opts_done = false;
    let mut i = 0usize;
    while i < args.len() {
        let a = args[i].as_str();
        if opts_done || !a.starts_with('-') || a == "-" {
            files.push(a.to_string());
            i += 1;
            continue;
        }
        if a == "--" {
            opts_done = true;
            i += 1;
            continue;
        }
        let expanded = crate::fast::expand_option(a, LONG_OPTIONS);
        let a = expanded.as_ref();
        if a == "--quiet" || a == "--silent" {
            quiet = true;
        } else if a == "--posix" {
            run.posix = true;
        } else if a == "--regexp-extended" {
            enable_ere(&mut ere_from, &scripts);
        } else if a == "--null-data" {
            sep = 0;
        } else if a == "--unbuffered" || a == "-u" || a == "--separate" || a == "-s" {
            // single stdin stream: -s is a no-op
        } else if a == "--expression" {
            i += 1;
            scripts.push(args.get(i)?.clone());
        } else if let Some(s) = a.strip_prefix("--expression=") {
            scripts.push(s.to_string());
        } else if !a.starts_with("--") {
            let bytes = a.as_bytes();
            let mut k = 1;
            while k < bytes.len() {
                match bytes[k] {
                    b'n' => quiet = true,
                    b'E' | b'r' => enable_ere(&mut ere_from, &scripts),
                    b'z' => sep = 0,
                    b's' | b'u' => {}
                    b'e' => {
                        if k + 1 < bytes.len() {
                            scripts.push(a[k + 1..].to_string());
                        } else {
                            i += 1;
                            scripts.push(args.get(i)?.clone());
                        }
                        break;
                    }
                    _ => return None,
                }
                k += 1;
            }
        } else {
            return None;
        }
        i += 1;
    }
    if scripts.is_empty() {
        if files.is_empty() {
            return None;
        }
        scripts.push(files.remove(0));
    }
    if !(files.is_empty() || (files.len() == 1 && files[0] == "-")) {
        return None;
    }
    if scripts.first().is_some_and(|s| s.starts_with("#n")) {
        quiet = true;
    }
    let full_script = if scripts.len() == 1 {
        scripts.pop().unwrap()
    } else {
        scripts.join("\n")
    };
    let syntax = SedSyntax { ere_from, c_locale, posix: run.posix, sep };
    let mut cmds = take_cached_sed_cmds(&full_script, syntax).ok()?;
    if cmds_has_side_io(&cmds) {
        return_cached_sed_cmds(full_script, syntax, cmds);
        return None;
    }
    let mut out_buf = Vec::with_capacity(input.len() + 16);
    let mut unterminated = false;
    let mut src = match LineSource::from_bytes(input.to_vec(), sep, io) {
        Ok(s) => s,
        Err(_) => {
            return_cached_sed_cmds(full_script, syntax, cmds);
            return None;
        }
    };
    let res = run_stream_src(&mut cmds, quiet, sep, &mut src, &mut out_buf, cwd, io, &mut unterminated, None, &mut run);
    return_cached_sed_cmds(full_script, syntax, cmds);
    match res {
        Ok(code) => Some((out_buf, code)),
        Err(e) => {
            io.errf(format_args!("sed: {}\n", e));
            Some((out_buf, sed_err_code(&e)))
        }
    }
}

#[inline(never)]
pub fn run_with_env(
    args: Vec<String>,
    io: &Io,
    cwd: PathBuf,
    c_locale: bool,
    posixly_correct: bool,
    env_override: Option<Vec<(String, String)>>,
) -> i32 {
    let mut quiet = false;
    let mut ere_from = usize::MAX;
    let mut separate = false;
    let mut run = SedRun { posixly_correct, ..SedRun::default() };
    let mut sep = b'\n';
    let mut in_place: Option<String> = None;
    let mut sandbox = false;
    let mut script_files = Vec::new();
    let mut follow_symlinks = false;
    let mut scripts: Vec<String> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    let mut opts_done = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if opts_done || !a.starts_with('-') || a == "-" {
            files.push(a.to_string());
            i += 1;
            continue;
        }
        if a == "--" {
            opts_done = true;
            i += 1;
            continue;
        }
        let expanded = crate::fast::expand_option(a, LONG_OPTIONS);
        let a = expanded.as_ref();
        if a == "--quiet" || a == "--silent" {
            quiet = true;
        } else if a == "--posix" {
            run.posix = true;
        } else if a == "--regexp-extended" {
            enable_ere(&mut ere_from, &scripts);
        } else if a == "--null-data" {
            sep = 0;
        } else if a == "--separate" || a == "-s" {
            separate = true;
        } else if a == "--unbuffered" || a == "-u" {
            run.unbuffered = true;
        } else if a == "--line-length" || a.starts_with("--line-length=") {
            let val = a.strip_prefix("--line-length=").or_else(|| {
                i += 1;
                args.get(i).map(String::as_str)
            });
            let Some(val) = val else {
                io.err("sed: option '--line-length' requires an argument\n");
                return 1;
            };
            run.line_length = Some(val.parse().unwrap_or(0));
        } else if a == "--sandbox" {
            sandbox = true;
        } else if a == "--follow-symlinks" {
            follow_symlinks = true;
        } else if a == "--in-place" {
            in_place = Some(String::new());
        } else if let Some(suf) = a.strip_prefix("--in-place=") {
            in_place = Some(suf.to_string());
        } else if a == "--expression" {
            i += 1;
            match args.get(i) {
                Some(s) => scripts.push(s.clone()),
                None => {
                    io.err("sed: option '--expression' requires an argument\n");
                    return 1;
                }
            }
        } else if let Some(s) = a.strip_prefix("--expression=") {
            scripts.push(s.to_string());
        } else if a == "--file" {
            i += 1;
            match args.get(i) {
                Some(f) => match read_script_file(&cwd, f, io) {
                    Ok(s) => {
                        script_files.push((scripts.len(), f.to_string()));
                        scripts.push(s);
                    }
                    Err(e) => {
                        io.errf(format_args!("sed: {}\n", e));
                        return 4;
                    }
                },
                None => {
                    io.err("sed: option '--file' requires an argument\n");
                    return 1;
                }
            }
        } else if let Some(f) = a.strip_prefix("--file=") {
            match read_script_file(&cwd, f, io) {
                Ok(s) => {
                    script_files.push((scripts.len(), f.to_string()));
                    scripts.push(s);
                }
                Err(e) => {
                    io.errf(format_args!("sed: {}\n", e));
                    return 4;
                }
            }
        } else if a == "--version" {
            io.out("sed (flash-sh)\n");
            return 0;
        } else if a == "--help" {
            io.out("Usage: sed [OPTION]... {script} [input-file]...\n");
            return 0;
        } else if !a.starts_with("--") {
            let bytes = a.as_bytes();
            let mut k = 1;
            while k < bytes.len() {
                match bytes[k] {
                    b'n' => quiet = true,
                    b'E' | b'r' => enable_ere(&mut ere_from, &scripts),
                    b'z' => sep = 0,
                    b's' => separate = true,
                    b'u' => run.unbuffered = true,
                    b'l' => {
                        let val = if k + 1 < bytes.len() {
                            &a[k + 1..]
                        } else {
                            i += 1;
                            let Some(val) = args.get(i) else {
                                io.err("sed: option requires an argument -- 'l'\n");
                                return 1;
                            };
                            val
                        };
                        run.line_length = Some(val.parse().unwrap_or(0));
                        break;
                    }
                    b'i' => {
                        in_place = Some(a[k + 1..].to_string());
                        break;
                    }
                    b'e' => {
                        if k + 1 < bytes.len() {
                            scripts.push(a[k + 1..].to_string());
                        } else {
                            i += 1;
                            match args.get(i) {
                                Some(s) => scripts.push(s.clone()),
                                None => {
                                    io.err("sed: option requires an argument -- 'e'\n");
                                    return 1;
                                }
                            }
                        }
                        break;
                    }
                    b'f' => {
                        let f = if k + 1 < bytes.len() {
                            a[k + 1..].to_string()
                        } else {
                            i += 1;
                            match args.get(i) {
                                Some(s) => s.clone(),
                                None => {
                                    io.err("sed: option requires an argument -- 'f'\n");
                                    return 1;
                                }
                            }
                        };
                        match read_script_file(&cwd, &f, io) {
                            Ok(s) => {
                                script_files.push((scripts.len(), f));
                                scripts.push(s);
                            }
                            Err(e) => {
                                io.errf(format_args!("sed: {}\n", e));
                                return 4;
                            }
                        }
                        break;
                    }
                    c => {
                        crate::applets::err_invalid_opt(io, "sed", c as char);
                        return 1;
                    }
                }
                k += 1;
            }
        } else {
            crate::applets::err_unrec_opt(io, "sed", a);
            return 1;
        }
        i += 1;
    }

    if scripts.is_empty() {
        if files.is_empty() {
            io.err("sed: no input script\n");
            return 1;
        }
        scripts.push(files.remove(0));
    }

    if scripts.first().is_some_and(|s| s.starts_with("#n")) {
        quiet = true;
    }
    let full_script = if scripts.len() == 1 { scripts.pop().unwrap() } else { scripts.join("\n") };
    let syntax = SedSyntax { ere_from, c_locale, posix: run.posix, sep };
    let mut cmds = match take_cached_sed_cmds(&full_script, syntax) {
        Ok(c) => c,
        Err(SedParseErr::MissingLabel(lbl)) => {
            io.errf(format_args!("sed: can't find label for jump to `{}'\n", lbl));
            return 4;
        }
        Err(SedParseErr::Syntax(e, mut pos)) => {
            let mut index = 0;
            for part in &scripts {
                let len = part.chars().count();
                if pos <= len { break; }
                index += 1;
                pos -= len + 1;
            }
            let part = scripts.get(index).unwrap_or(&full_script);
            if let Some((_, file)) = script_files.iter().find(|(i, _)| *i == index) {
                let line = 1 + part.chars().take(pos + 1).filter(|&c| c == '\n').count();
                io.errf(format_args!("sed: file {file} line {line}: {e}\n"));
            } else {
                let expr = index + 1 - script_files.iter().filter(|(i, _)| *i < index).count();
                let offset: usize = part.chars().take(pos).map(char::len_utf8).sum();
                io.errf(format_args!("sed: -e expression #{expr}, char {offset}: {e}\n"));
            }
            return 1;
        }
    };

    if sandbox && cmds_has_side_io(&cmds) {
        io.err("sed: e/r/w commands disabled in sandbox mode\n");
        return 1;
    }

    if let Some(ref suf) = in_place {
        if files.is_empty() {
            io.err("sed: no input files\n");
            return 4;
        }
        let mut exit_code = 0;
        let mut paths = Vec::with_capacity(files.len());
        let mut inputs = Vec::with_capacity(files.len());
        for fname in &files {
            let p = path::resolve(&cwd, fname);
            if follow_symlinks && p.is_symlink() {
                match path::canonicalize_clean(&p) {
                    Ok(target) => {
                        inputs.push((fname, Some(crate::shell::encode_os_str(target.as_os_str(), false))));
                        paths.push(target);
                    }
                    Err(e) => {
                        io.errf(format_args!("sed: {}\n", sed_cant_read(std::path::Path::new(fname), &e)));
                        return 4;
                    }
                }
            } else {
                inputs.push((fname, None));
                paths.push(p);
            }
        }
        for ((fname, target), p) in inputs.into_iter().zip(&paths) {
            let meta = match std::fs::metadata(p) {
                Ok(m) if m.is_file() => m,
                Ok(_) => {
                    io.errf(format_args!("sed: couldn't edit {}: not a regular file\n", fname));
                    return 4;
                }
                Err(e) => {
                    io.errf(format_args!("sed: {}\n", sed_cant_read(std::path::Path::new(fname), &e)));
                    exit_code = 2;
                    continue;
                }
            };
            let (tmp, file) = match sed_temp(p) {
                Ok(pair) => pair,
                Err(e) => return report_sed_error(io, &sed_write_error(e)),
            };
            reset_cmds(&mut cmds);
            let mut out = BufWriter::with_capacity(64 * 1024, file);
            let inputs = [Some(p.clone())];
            // A range-print fast path can consume q without telling the outer
            // loop. Keep explicit quits on the interpreter for separate files.
            let fast = if run.unbuffered { None } else {
                try_fast_subst(&cmds, quiet, sep, &inputs, None, &mut out, io, true)
                    .or_else(|| try_fast_trans(&cmds, quiet, sep, &inputs, None, &mut out, io, true))
                    .or_else(|| if cmds.len() == 1 {
                        try_fast_range_print(&cmds, quiet, sep, &inputs, None, &mut out, io, true)
                    } else { None })
                    .or_else(|| try_fast_range_delete(&cmds, quiet, sep, &inputs, None, &mut out, io, true))
                    .or_else(|| try_fast_regex_filter(&cmds, quiet, sep, &inputs, None, &mut out, io, true))
            };
            let result = fast.unwrap_or_else(|| run_stream(
                &mut cmds, quiet, sep, vec![(fname.clone(), Some(p.clone()))], None,
                &mut out, cwd.clone(), io, true, &mut false, env_override.as_deref(), &mut run,
            ));
            let result = result.and_then(|code| {
                out.flush().map_err(sed_write_error)?;
                out.get_ref().set_permissions(meta.permissions()).map_err(sed_write_error)?;
                Ok(code)
            });
            drop(out);
            let result = result.and_then(|code| {
                sed_replace(&cwd, p, &tmp, target.as_deref().unwrap_or(fname), suf, &paths)?;
                Ok(code)
            });
            match result {
                Ok(c) if run.quit => return if c != 0 { c } else { exit_code },
                Ok(_) => {}
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    let status = report_sed_error(io, &e);
                    if status != 2 { return status; }
                    exit_code = status;
                }
            }
        }
        return exit_code;
    }

    let has_non_stdin_dev_fd = files.iter().any(|f| sed_dev_fd(f).is_some_and(|n| n != 0));
    let inputs: Vec<(String, Option<PathBuf>)> = if files.is_empty() {
        vec![("-".to_string(), None)]
    } else {
        files
            .iter()
            .map(|f| {
                if f == "-" || sed_dev_fd(f) == Some(0) {
                    (f.clone(), None)
                } else {
                    (f.clone(), Some(path::resolve(&cwd, f)))
                }
            })
            .collect()
    };
    let fast_inputs: Vec<Option<PathBuf>> = inputs.iter().map(|(_, p)| p.clone()).collect();
    let stdin_f = if inputs.iter().any(|(_, x)| x.is_none()) {
        let Some(f) = io.fds[0].as_deref() else {
            return report_sed_error(io, "read error on stdin: Bad file descriptor");
        };
        match f.try_clone() {
            Ok(f) => Some(f),
            Err(e) => return report_sed_error(io, &format!("read error on stdin: {}", e)),
        }
    } else {
        None
    };
    // A quiet script can run successfully with stdout closed.
    struct ClosedOutput;
    impl Write for ClosedOutput {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("Bad file descriptor"))
        }
        fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
    }
    let mut fd;
    let mut closed = ClosedOutput;
    let dest: &mut dyn Write = match io.fds[1].as_deref() {
        Some(f) => { fd = f; &mut fd }
        None => &mut closed,
    };
    let mut out = BufWriter::with_capacity(if run.unbuffered || io.fds[1].is_none() { 0 } else { 64 * 1024 }, dest);

    // -s / --separate: treat each input file independently (reset line_no, ranges, $ EOF)
    if separate && inputs.len() > 1 {
        let mut stdin_opt = stdin_f;
        let mut exit_code = 0;
        let mut unterminated_out = false;
        for inp in inputs {
            reset_cmds(&mut cmds);
            let this_stdin = if inp.1.is_none() { stdin_opt.take() } else { None };
            let r = run_stream(&mut cmds, quiet, sep, vec![inp], this_stdin, &mut out, cwd.clone(), io, false, &mut unterminated_out, env_override.as_deref(), &mut run);
            match r {
                Ok(c) if run.quit => return if c != 0 { c } else { exit_code },
                Ok(c) if c != 0 => exit_code = c,
                Ok(_) => {}
                Err(e) => return report_sed_error(io, &e),
            }
        }
        return exit_code;
    }

    let mut unterminated_out = false;
    let r = match if has_non_stdin_dev_fd || run.unbuffered || fast_inputs.iter().flatten().any(|p| path::invalid_prefix(p)) {
        None
    } else {
        try_fast_subst(&cmds, quiet, sep, &fast_inputs, stdin_f.as_ref().and_then(|f| f.try_clone().ok()), &mut out, io, false)
            .or_else(|| try_fast_trans(&cmds, quiet, sep, &fast_inputs, stdin_f.as_ref().and_then(|f| f.try_clone().ok()), &mut out, io, false))
            .or_else(|| try_fast_range_print(&cmds, quiet, sep, &fast_inputs, stdin_f.as_ref().and_then(|f| f.try_clone().ok()), &mut out, io, false))
            .or_else(|| try_fast_range_delete(&cmds, quiet, sep, &fast_inputs, stdin_f.as_ref().and_then(|f| f.try_clone().ok()), &mut out, io, false))
            .or_else(|| try_fast_regex_filter(&cmds, quiet, sep, &fast_inputs, stdin_f.as_ref().and_then(|f| f.try_clone().ok()), &mut out, io, false))
    } {
        Some(res) => res,
        None => run_stream(&mut cmds, quiet, sep, inputs, stdin_f, &mut out, cwd, io, false, &mut unterminated_out, env_override.as_deref(), &mut run),
    };
    let rc = match r {
        Ok(code) => code,
        Err(e) => report_sed_error(io, &e),
    };
    return_cached_sed_cmds(full_script, syntax, cmds);
    rc
}

fn sed_temp(p: &std::path::Path) -> std::io::Result<(PathBuf, File)> {
    for _ in 0..64 {
        let tmp = p.with_file_name(format!(".sed-{}-{}.tmp", std::process::id(), crate::shell::random_alnum(10)));
        match crate::shell::open_private_temp_file(&tmp) {
            Ok(f) => return Ok((tmp, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

fn sed_replace(cwd: &std::path::Path, p: &std::path::Path, tmp: &std::path::Path, fname: &str, suffix: &str, inputs: &[PathBuf]) -> Result<(), String> {
    use crate::applets::fs_ops::{backup_conflicts_with_paths, commit_replace_entry, same_file_id, StagedBackup};
    let mut backup = None;
    if !suffix.is_empty() && suffix != "*" {
        let name = if suffix.contains('*') { suffix.replace('*', fname) } else { format!("{}{}", fname, suffix) };
        let bak = path::resolve(cwd, &name);
        // A hard-linked backup already names the original inode. Otherwise
        // rename the directory entry, never copy over an existing peer.
        if p != bak && !same_file_id(p, &bak, false, false) {
            // Wildcard edits may include both a file and its backup. Protect
            // pending inputs as well as results written earlier in this run.
            if inputs.len() > 1 && backup_conflicts_with_paths(&bak, inputs) {
                return Err(format!("write error: backing up '{}' might destroy another input", fname));
            }
            backup = Some(StagedBackup::stage(p, &bak, fname).map_err(|msg| format!("write error: {}", msg))?);
        }
    }
    if let Err(e) = commit_replace_entry(tmp, p) {
        if let Some(b) = backup { b.rollback(); }
        return Err(sed_write_error(e));
    }
    if let Some(b) = backup { b.commit(); }
    Ok(())
}

#[inline]
fn sed_err_code(e: &str) -> i32 {
    if e == "Broken pipe" {
        141
    } else if e.starts_with("read error") || e.starts_with("write error") || e.starts_with("couldn't open file ") {
        4
    } else if e.starts_with("can't read ") {
        2
    } else {
        1
    }
}

#[cold]
fn report_sed_error(io: &Io, msg: &str) -> i32 {
    let code = sed_err_code(msg);
    if code != 141 {
        io.errf(format_args!("sed: {}\n", msg));
    }
    code
}

fn sed_open_file(p: &std::path::Path) -> Result<File, (bool, String)> {
    match path::open_read(p) {
        Ok(f) => {
            #[cfg(not(windows))]
            if f.metadata().is_ok_and(|m| m.is_dir()) {
                return Err((true, format!("read error on {}: Is a directory", p.display())));
            }
            Ok(f)
        }
        Err(e) => {
            #[cfg(windows)]
            if e.kind() == std::io::ErrorKind::PermissionDenied && p.is_dir() {
                return Err((true, format!("read error on {}: Is a directory", p.display())));
            }
            Err((false, sed_cant_read(p, &e)))
        }
    }
}

#[cold]
#[inline(never)]
fn sed_cant_read(p: &std::path::Path, e: &std::io::Error) -> String {
    format!("can't read {}: {}", p.display(), crate::shell::io_err_text(e))
}

fn sed_dev_fd(path: &str) -> Option<usize> {
    match path {
        "/dev/stdin" => Some(0),
        "/dev/stdout" => Some(1),
        "/dev/stderr" => Some(2),
        _ => path
            .strip_prefix("/dev/fd/")
            .or_else(|| path.strip_prefix("/proc/self/fd/"))?
            .parse::<usize>()
            .ok(),
    }
}

fn read_script_file(cwd: &PathBuf, f: &str, io: &Io) -> Result<String, String> {
    if let Some(fd_num) = if f == "-" { Some(0) } else { sed_dev_fd(f) } {
        if let Some(fd) = io.get_fd(fd_num) {
            let mut bytes = Vec::new();
            let mut r = &**fd;
            r.read_to_end(&mut bytes)
                .map_err(|e| format!("couldn't open file {}: {}", f, crate::shell::io_err_text(&e)))?;
            return Ok(crate::shell::encode_raw_vec(bytes));
        }
        if cfg!(windows) || fd_num <= 2 {
            return Err(format!("couldn't open file {}: Bad file descriptor", f));
        }
    }
    let p = path::resolve(cwd, f);
    std::fs::read(&p)
        .map(crate::shell::encode_raw_vec)
        .map_err(|e| format!("couldn't open file {}: {}", f, crate::shell::io_err_text(&e)))
}
