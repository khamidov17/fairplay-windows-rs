//! The server-supplied "finish page" pattern of a Canvas exam. Port of `CanvasFinish.cs`.
//!
//! The pattern comes from the exam server, so it is first judged by the same structural
//! safety rules as the C# app (no back-references or lookbehind, no nested or alternating
//! repeated groups, at most two open-ended repeats, adjacent open repeats must differ).
//! The `regex` crate then compiles it; it matches in linear time, so the .NET 100 ms match
//! timeout has no counterpart here (`MATCH_TIMEOUT` is kept only for the shell's information).

use crate::canvas::CanvasUrl;
use regex::{Regex, RegexBuilder};
use std::time::Duration;

pub const MAX_PATTERN: usize = 300;
pub const MAX_INPUT: usize = 512;
pub const MAX_OPEN_REPEATS: usize = 2;
pub const MATCH_TIMEOUT: Duration = Duration::from_millis(100);

pub fn compile(pattern: Option<&str>) -> Option<Regex> {
    let pattern = pattern.filter(|p| !p.is_empty() && p.chars().count() <= MAX_PATTERN)?;
    if !is_safe(pattern) {
        return None;
    }
    RegexBuilder::new(pattern).size_limit(1 << 20).build().ok()
}

pub fn matches(url: Option<&str>, regex: Option<&Regex>) -> bool {
    let (Some(regex), Some(u)) = (regex, CanvasUrl::parse(url)) else {
        return false;
    };
    let text: String = u.decoded_path().chars().take(MAX_INPUT).collect();
    regex.is_match(&text)
}

#[derive(Default)]
struct GroupInfo {
    alternation: bool,
    quantifier: bool,
    nested: bool,
}

pub fn is_safe(pattern: &str) -> bool {
    if pattern.chars().count() > MAX_PATTERN {
        return false;
    }
    if pattern.contains("(?<=") || pattern.contains("(?<!") {
        return false;
    }
    let chars: Vec<char> = pattern.chars().collect();
    let mut stack: Vec<GroupInfo> = Vec::new();
    let mut in_class = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            if let Some(&n) = chars.get(i + 1)
                && (('1'..='9').contains(&n) || n == 'k')
            {
                return false;
            }
            i += 2;
            continue;
        }
        if in_class {
            if c == ']' {
                in_class = false;
            }
            i += 1;
            continue;
        }
        match c {
            '[' => in_class = true,
            '(' => {
                if let Some(top) = stack.last_mut() {
                    top.nested = true;
                }
                stack.push(GroupInfo::default());
            }
            ')' => {
                let Some(group) = stack.pop() else {
                    return false;
                };
                let next = chars.get(i + 1).copied().unwrap_or('\0');
                let repeated = matches!(next, '+' | '*' | '{');
                if repeated && (group.alternation || group.quantifier || group.nested) {
                    return false;
                }
                if let Some(top) = stack.last_mut() {
                    if group.alternation {
                        top.alternation = true;
                    }
                    if group.quantifier || repeated {
                        top.quantifier = true;
                    }
                }
            }
            '|' => {
                if let Some(top) = stack.last_mut() {
                    top.alternation = true;
                }
            }
            '+' | '*' | '{' => {
                if let Some(top) = stack.last_mut() {
                    top.quantifier = true;
                }
            }
            _ => {}
        }
        i += 1;
    }
    stack.is_empty() && repeats_safe(pattern)
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Literal,
    Digit,
    Word,
    Space,
    Any,
}

#[derive(Clone, Copy)]
struct Atom {
    kind: Kind,
    lit: char,
}

#[derive(Clone, Copy)]
struct Item {
    atom: Atom,
    open: bool,
}

struct Quant {
    present: bool,
    open: bool,
    next: usize,
}

fn is_digit(c: char) -> bool {
    c.is_ascii_digit()
}

fn quantifier_at(chars: &[char], j: usize) -> Quant {
    let mut q = Quant {
        present: false,
        open: false,
        next: j,
    };
    let Some(&c) = chars.get(j) else {
        return q;
    };
    match c {
        '*' | '+' => {
            q = Quant {
                present: true,
                open: true,
                next: j + 1,
            }
        }
        '?' => {
            q = Quant {
                present: true,
                open: false,
                next: j + 1,
            }
        }
        '{' => {
            let mut k = j + 1;
            let mut digits = 0;
            while k < chars.len() && is_digit(chars[k]) {
                k += 1;
                digits += 1;
            }
            if digits == 0 || k >= chars.len() {
                return q;
            }
            if chars[k] == '}' {
                q = Quant {
                    present: true,
                    open: false,
                    next: k + 1,
                };
            } else if chars[k] == ',' {
                k += 1;
                let mut max_digits = 0;
                while k < chars.len() && is_digit(chars[k]) {
                    k += 1;
                    max_digits += 1;
                }
                if k >= chars.len() || chars[k] != '}' {
                    return q;
                }
                q = Quant {
                    present: true,
                    open: max_digits == 0,
                    next: k + 1,
                };
            }
        }
        _ => {}
    }
    if q.present && q.next < chars.len() && chars[q.next] == '?' {
        q.next += 1;
    }
    q
}

fn is_word_char(c: char) -> bool {
    c == '_' || c.is_ascii_lowercase() || c.is_ascii_digit()
}

fn is_space_char(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{0B}' | '\u{0C}')
}

fn differs(a: Atom, b: Atom) -> bool {
    match (a.kind, b.kind) {
        (Kind::Literal, Kind::Literal) => a.lit != b.lit,
        (Kind::Literal, Kind::Digit) => !is_digit(a.lit),
        (Kind::Digit, Kind::Literal) => !is_digit(b.lit),
        (Kind::Literal, Kind::Word) => !is_word_char(a.lit),
        (Kind::Word, Kind::Literal) => !is_word_char(b.lit),
        (Kind::Literal, Kind::Space) => !is_space_char(a.lit),
        (Kind::Space, Kind::Literal) => !is_space_char(b.lit),
        (Kind::Digit, Kind::Space)
        | (Kind::Space, Kind::Digit)
        | (Kind::Word, Kind::Space)
        | (Kind::Space, Kind::Word) => true,
        _ => false,
    }
}

fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

pub fn repeats_safe(pattern: &str) -> bool {
    let chars: Vec<char> = pattern.chars().collect();
    let mut open_count = 0usize;
    let mut contexts: Vec<Option<Item>> = vec![None];
    let mut i = 0;
    let any = Atom {
        kind: Kind::Any,
        lit: '\0',
    };

    let check =
        |atom: Atom, repeated: bool, open_count: &mut usize, contexts: &[Option<Item>]| -> bool {
            if repeated {
                *open_count += 1;
                if let Some(prev) = contexts.last().copied().flatten()
                    && prev.open
                    && !differs(prev.atom, atom)
                {
                    return false;
                }
            }
            *open_count <= MAX_OPEN_REPEATS
        };

    while i < chars.len() {
        let c = chars[i];
        let mut atom = any;
        let mut length = 1;
        match c {
            '\\' => {
                let Some(&e) = chars.get(i + 1) else {
                    return false;
                };
                length = 2;
                match e {
                    'd' => {
                        atom = Atom {
                            kind: Kind::Digit,
                            lit: '\0',
                        }
                    }
                    'w' => {
                        atom = Atom {
                            kind: Kind::Word,
                            lit: '\0',
                        }
                    }
                    's' => {
                        atom = Atom {
                            kind: Kind::Space,
                            lit: '\0',
                        }
                    }
                    _ => {
                        if (e as u32) < 128 && !e.is_alphanumeric() {
                            atom = Atom {
                                kind: Kind::Literal,
                                lit: lower(e),
                            };
                        }
                    }
                }
            }
            '[' => {
                let mut k = i + 1;
                let mut closed = false;
                while k < chars.len() {
                    if chars[k] == '\\' {
                        k += 2;
                        continue;
                    }
                    if chars[k] == ']' {
                        closed = true;
                        break;
                    }
                    k += 1;
                }
                if !closed {
                    return false;
                }
                length = k - i + 1;
            }
            '(' => {
                contexts.push(None);
                i += 1;
                continue;
            }
            ')' => {
                if contexts.len() <= 1 {
                    return false;
                }
                let inner = contexts.pop().flatten();
                let gq = quantifier_at(&chars, i + 1);
                if !check(any, gq.open, &mut open_count, &contexts) {
                    return false;
                }
                let last = contexts.len() - 1;
                contexts[last] = Some(Item {
                    atom: any,
                    open: gq.open || inner.is_some_and(|x| x.open),
                });
                i = if gq.present { gq.next } else { i + 1 };
                continue;
            }
            '|' | '^' | '$' => {
                let last = contexts.len() - 1;
                contexts[last] = None;
                i += 1;
                continue;
            }
            '.' => {}
            '*' | '+' | '?' | '{' => {
                let lq = quantifier_at(&chars, i);
                if lq.present {
                    if lq.open {
                        open_count += 1;
                    }
                    if open_count > MAX_OPEN_REPEATS {
                        return false;
                    }
                    i = lq.next;
                    continue;
                }
                atom = Atom {
                    kind: Kind::Literal,
                    lit: c,
                };
            }
            _ => {
                if (c as u32) < 128 {
                    atom = Atom {
                        kind: Kind::Literal,
                        lit: lower(c),
                    };
                }
            }
        }
        let q = quantifier_at(&chars, i + length);
        if !check(atom, q.open, &mut open_count, &contexts) {
            return false;
        }
        let last = contexts.len() - 1;
        contexts[last] = Some(Item { atom, open: q.open });
        i = if q.present { q.next } else { i + length };
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_defaults_compile() {
        assert!(compile(Some(r"/quizzes/\d+/(submissions/\d+|history)")).is_some());
        assert!(compile(Some("submission-confirmation|submission-screen")).is_some());
        assert!(compile(Some(r"/assignments/\d+/submissions/\d+")).is_some());
        assert!(compile(None).is_none() && compile(Some("")).is_none());
    }

    #[test]
    fn references_lookbehind_and_syntax_errors_refused() {
        for p in [
            "(a)\\1",
            "(?<name>a)\\k<name>",
            "(?<=a)b",
            "(?<!a)b",
            "(",
            "a)",
            "[a",
            "a\\",
        ] {
            assert!(compile(Some(p)).is_none(), "{p}");
        }
        assert!(compile(Some(&"a".repeat(301))).is_none());
        assert!(compile(Some(&"a".repeat(300))).is_some());
    }

    #[test]
    fn backtracking_shapes_refused() {
        for p in [
            "(a|aa)+$",
            "(a|a)*$",
            "((a+))+",
            "(a+)+$",
            "(a*)*",
            r"(\d{2})+",
            "((ab))+",
            "(x(a+))*",
        ] {
            assert!(compile(Some(p)).is_none(), "{p}");
        }
        assert!(is_safe("(a|b)?c") && is_safe("[+*{]x"));
    }

    #[test]
    fn unsafe_and_safe_repeats() {
        let unsafe_repeats = [
            ".*.*x",
            ".*.*.*x",
            "a+a+",
            "(a+)+",
            ".+.+",
            r"\d+\d+",
            r"\w+\d+",
            "a*A*",
            "a+?a+",
            r"\s+\s*",
            "a+.+",
            ".+a+",
            "[ab]+[ab]+",
            "(ab)*c*c*",
            "a{2,}a{3,}",
            "a+b+c+",
            "a+/b+/c+",
            "(x+)y+z+",
            "(a*b*)c*",
            "(b*)+",
            "é+é+",
            r"\D+\d+",
            r"\b+\b+",
            "a+\\w+",
            " +\\s+",
        ];
        for p in unsafe_repeats {
            assert!(!is_safe(p), "unsafe {p}");
        }
        let safe_repeats = [
            r"\d+\s+",
            "a+b+",
            r"\s+\d+",
            r"\w+\s+",
            r"\s+\w+",
            r"a+\d+",
            r"\d+a+",
            "a+/b+",
            "a+?b+",
            "a+bc+",
            "a*b?c*",
            "a{2}a{3,}",
            "a{1,3}a+",
            ".*x",
            "x.*y",
            "(a|b)?c",
            "a+(b)c+",
            "a+/+",
            "_+\\s+",
            "-+\\d+",
            "a+\\.+",
            r"/quizzes/\d+/(submissions/\d+|history)",
            "submission-confirmation|submission-screen",
            r"/assignments/\d+/submissions/\d+",
            r"/submissions/\d+",
        ];
        for p in safe_repeats {
            assert!(is_safe(p), "safe {p}");
        }
        assert!(is_safe("a+/b+") && !is_safe("a+/b+/c+") && !is_safe("a+/b{2,}/c*"));
        assert!(
            is_safe("a{2}/b{3}/c{1,4}/d?/e?") && is_safe("a+/(b|c+)") && !is_safe("a+/(b+|c+)")
        );
    }

    #[test]
    fn finish_matches_the_decoded_path_only() {
        let re = compile(Some(r"/submissions/\d+"));
        let m = |u: &str| matches(Some(u), re.as_ref());
        assert!(m("https://c.example.edu/q/submissions/7?x=1"));
        assert!(!m("https://c.example.edu/q/take?x=/submissions/7"));
        assert!(!m("https://c.example.edu/q/take#/submissions/7"));
        assert!(!m("https://submissions.example.edu/q/take"));
        assert!(!m(&format!(
            "https://c.example.edu/{}/submissions/7",
            "a".repeat(600)
        )));
        let classic = compile(Some(r"/quizzes/\d+/(submissions/\d+|history)"));
        assert!(matches(
            Some("https://canvas.dku.edu/courses/1/quizzes/22/submissions/333"),
            classic.as_ref()
        ));
        assert!(!matches(
            Some("https://canvas.dku.edu/courses/1/quizzes/22/take"),
            classic.as_ref()
        ));
        assert!(!matches(
            Some("https://canvas.dku.edu/courses/1/quizzes/22/submissions/333"),
            None
        ));
        let slow = compile(Some("(a|b)?(a|b)?c"));
        assert!(
            slow.is_some()
                && !matches(
                    Some(&format!("https://c.example.edu/{}", "a".repeat(400))),
                    slow.as_ref()
                )
        );
    }
}
