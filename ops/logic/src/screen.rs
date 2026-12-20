// SPDX-License-Identifier: Apache-2.0
//! The grammar of a screen snapshot, checked by the operations that store one and by the fleet
//! drone before it reports one; and the cleaning the drone applies to what the pane host sends.
//!
//! A snapshot has at most [`MAX_LINES`] lines, each at most [`MAX_LINE_CHARS`] characters (not
//! counting colour sequences), at most [`MAX_BYTES`] bytes in UTF-8. The only escape sequences
//! are colours and attributes (SGR, `ESC [ <0 to 32 of 0-9 ; :> m`). Every other character is a
//! newline, a tab or at least U+0020, and none of U+007F to U+009F, the zero-width and
//! direction marks U+200B to U+200F, U+202A to U+202E, U+2066 to U+2069, or U+FEFF.

pub const MAX_LINES: usize = 50;
pub const MAX_LINE_CHARS: usize = 1000;
pub const MAX_BYTES: usize = 65_536;
/// Parameter characters of one SGR sequence at most.
pub const MAX_SGR_PARAMS: usize = 32;

/// Characters that never appear in a snapshot (besides other control characters): C1 controls,
/// zero-width and direction marks, invisible separators, soft hyphen, tag characters.
pub fn forbidden(c: char) -> bool {
    matches!(c as u32,
        0x7f..=0x9f | 0xad | 0x061c | 0x180e | 0x200b..=0x200f | 0x2028 | 0x2029 | 0x202a..=0x202e
        | 0x2060..=0x2064 | 0x2066..=0x2069 | 0xfeff | 0xe0000..=0xe007f)
        || ((c as u32) < 0x20 && c != '\n' && c != '\t')
}

/// Why a snapshot is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    TooManyLines(usize),
    LineTooLong { line: usize, chars: usize },
    TooLarge(usize),
    Escape { at: usize },
    LongSgr { at: usize },
    Character { at: usize, code: u32 },
}

impl Refusal {
    /// A short word for error parameters.
    pub fn reason(&self) -> &'static str {
        match self {
            Refusal::TooManyLines(_) => "too_many_lines",
            Refusal::LineTooLong { .. } => "line_too_long",
            Refusal::TooLarge(_) => "too_large",
            Refusal::Escape { .. } => "escape",
            Refusal::LongSgr { .. } => "sgr_too_long",
            Refusal::Character { .. } => "character",
        }
    }
}

/// The lines of a snapshot: a final newline ends the last line and starts no new one.
fn lines(s: &str) -> Vec<&str> {
    if s.is_empty() {
        return Vec::new();
    }
    let s = s.strip_suffix('\n').unwrap_or(s);
    s.split('\n').collect()
}

/// The length of an SGR sequence at the start of `rest` (which starts with ESC), if it is one;
/// `Err(())` for an SGR form whose parameters are too long.
fn sgr_len(rest: &[char]) -> Option<Result<usize, ()>> {
    if rest.get(1) != Some(&'[') {
        return None;
    }
    let mut i = 2;
    while let Some(c) = rest.get(i) {
        if c.is_ascii_digit() || *c == ';' || *c == ':' {
            i += 1;
        } else {
            break;
        }
    }
    if rest.get(i) != Some(&'m') {
        return None;
    }
    if i - 2 > MAX_SGR_PARAMS {
        return Some(Err(()));
    }
    Some(Ok(i + 1))
}

/// Checks a snapshot against the grammar.
pub fn check(s: &str) -> Result<(), Refusal> {
    if s.len() > MAX_BYTES {
        return Err(Refusal::TooLarge(s.len()));
    }
    let ls = lines(s);
    if ls.len() > MAX_LINES {
        return Err(Refusal::TooManyLines(ls.len()));
    }
    let mut offset = 0usize;
    for (n, line) in ls.iter().enumerate() {
        let chars: Vec<char> = line.chars().collect();
        let mut i = 0;
        let mut visible = 0usize;
        while i < chars.len() {
            let c = chars[i];
            if c == '\u{1b}' {
                match sgr_len(&chars[i..]) {
                    Some(Ok(len)) => {
                        i += len;
                        continue;
                    }
                    Some(Err(())) => return Err(Refusal::LongSgr { at: offset + i }),
                    None => return Err(Refusal::Escape { at: offset + i }),
                }
            }
            if forbidden(c) {
                return Err(Refusal::Character {
                    at: offset + i,
                    code: c as u32,
                });
            }
            visible += 1;
            i += 1;
        }
        if visible > MAX_LINE_CHARS {
            return Err(Refusal::LineTooLong {
                line: n + 1,
                chars: visible,
            });
        }
        offset += chars.len() + 1;
    }
    Ok(())
}

/// Cleans what a pane host sent so that it passes [`check`]: keeps SGR sequences, drops every
/// other escape sequence (CSI, OSC up to BEL or ST, two-character escapes) and control characters
/// except newline and tab, replaces zero-width and direction marks by `?`, cuts lines to
/// [`MAX_LINE_CHARS`] visible characters, keeps the last [`MAX_LINES`] lines (trailing empty lines
/// dropped first) and drops lines from the top until the snapshot fits [`MAX_BYTES`].
pub fn clean(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len().min(MAX_BYTES));
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\u{1b}' {
            match sgr_len(&chars[i..]) {
                Some(Ok(len)) => {
                    out.extend(&chars[i..i + len]);
                    i += len;
                }
                Some(Err(())) => i += skip_csi(&chars[i..]),
                None => i += skip_escape(&chars[i..]),
            }
            continue;
        }
        if c == '\n' || c == '\t' {
            out.push(c);
        } else if (c as u32) < 0x20 || (0x7f..=0x9f).contains(&(c as u32)) {
            // dropped
        } else if forbidden(c) {
            out.push('?');
        } else {
            out.push(c);
        }
        i += 1;
    }
    let mut ls: Vec<String> = lines(&out).into_iter().map(cut_line).collect();
    while ls.last().is_some_and(|l| l.trim().is_empty()) {
        ls.pop();
    }
    if ls.len() > MAX_LINES {
        ls.drain(..ls.len() - MAX_LINES);
    }
    let mut joined = ls.join("\n");
    while joined.len() > MAX_BYTES && !ls.is_empty() {
        ls.remove(0);
        joined = ls.join("\n");
    }
    joined
}

/// A line cut to [`MAX_LINE_CHARS`] visible characters (SGR sequences do not count).
fn cut_line(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let mut visible = 0;
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\u{1b}'
            && let Some(Ok(len)) = sgr_len(&chars[i..])
        {
            out.extend(&chars[i..i + len]);
            i += len;
            continue;
        }
        if visible == MAX_LINE_CHARS {
            break;
        }
        out.push(chars[i]);
        visible += 1;
        i += 1;
    }
    out
}

/// Length of a CSI sequence (`ESC [` parameters, intermediates, one final byte).
fn skip_csi(rest: &[char]) -> usize {
    let mut i = 2;
    while let Some(c) = rest.get(i) {
        i += 1;
        if ('\u{40}'..='\u{7e}').contains(c) {
            break;
        }
    }
    i
}

/// Length of any escape sequence other than SGR at the start of `rest`.
fn skip_escape(rest: &[char]) -> usize {
    match rest.get(1) {
        Some('[') => skip_csi(rest),
        // OSC, DCS, SOS, PM, APC: up to BEL or ST (ESC \)
        Some(']' | 'P' | 'X' | '^' | '_') => {
            let mut i = 2;
            while let Some(c) = rest.get(i) {
                if *c == '\u{07}' {
                    return i + 1;
                }
                if *c == '\u{1b}' && rest.get(i + 1) == Some(&'\\') {
                    return i + 2;
                }
                i += 1;
            }
            i
        }
        Some(_) => 2,
        None => 1,
    }
}

#[cfg(test)]
/// The shared test vectors (`tests/vectors/screen.json`): the drone's cleaning and the
/// operations' check run against the same file.
pub fn tests_vectors() -> Vec<(String, String, Option<String>, Option<String>)> {
    let v: serde_json::Value =
        serde_json::from_str(include_str!("../../../tests/vectors/screen.json")).unwrap();
    v["check"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let screen = match e.get("generate") {
                Some(g) => {
                    let line: String = g["char"]
                        .as_str()
                        .unwrap()
                        .repeat(g["width"].as_u64().unwrap() as usize);
                    vec![line; g["lines"].as_u64().unwrap() as usize].join("\n")
                }
                None => e["screen"].as_str().unwrap().to_string(),
            };
            (
                e["name"].as_str().unwrap().to_string(),
                screen,
                e.get("refused")
                    .and_then(serde_json::Value::as_str)
                    .map(String::from),
                e.get("clean")
                    .and_then(serde_json::Value::as_str)
                    .map(String::from),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_follows_the_vectors() {
        for (name, screen, refused, _) in tests_vectors() {
            match (check(&screen), refused) {
                (Ok(()), None) => {}
                (Err(r), Some(reason)) => assert_eq!(r.reason(), reason, "{name}"),
                (got, want) => panic!("{name}: got {got:?}, want refusal {want:?}"),
            }
        }
    }

    #[test]
    fn clean_output_always_passes_the_check() {
        for (name, screen, _, want) in tests_vectors() {
            let c = clean(&screen);
            assert_eq!(check(&c), Ok(()), "{name}: {c:?}");
            if let Some(w) = want {
                assert_eq!(c, w, "{name}");
            }
            // cleaning is stable
            assert_eq!(clean(&c), c, "{name}");
        }
    }

    #[test]
    fn limits_are_exact() {
        let line = "x".repeat(MAX_LINE_CHARS);
        assert_eq!(check(&line), Ok(()));
        assert_eq!(
            check(&format!("{line}x")).unwrap_err().reason(),
            "line_too_long"
        );
        let colored = format!("\u{1b}[1;31m{line}\u{1b}[0m");
        assert_eq!(check(&colored), Ok(()), "colours do not count");
        let fifty = vec!["a"; MAX_LINES].join("\n");
        assert_eq!(check(&fifty), Ok(()));
        assert_eq!(
            check(&format!("{fifty}\n")),
            Ok(()),
            "a final newline starts no line"
        );
        assert_eq!(
            check(&format!("{fifty}\nb")).unwrap_err().reason(),
            "too_many_lines"
        );
        let sgr32 = format!("\u{1b}[{}m", "1".repeat(32));
        assert_eq!(check(&sgr32), Ok(()));
        let sgr33 = format!("\u{1b}[{}m", "1".repeat(33));
        assert_eq!(check(&sgr33).unwrap_err().reason(), "sgr_too_long");
    }
}
