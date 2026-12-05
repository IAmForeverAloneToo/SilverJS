//! The patterns `silverjs_regexp` matches (its generator, apart so that
//! a test reads it too): each node written as what it models, an
//! alternation always a group of its own, and whether it can match empty.

use std::fmt::Write;

/// How deep a pattern nests.
pub const MAX_DEPTH: u32 = 4;

pub struct Bytes<'a> {
    pub data: &'a [u8],
    pub at: usize,
}

impl Bytes<'_> {
    pub fn next(&mut self) -> u8 {
        let b = self.data.get(self.at).copied().unwrap_or(0);
        self.at += 1;
        b
    }

    pub fn done(&self) -> bool {
        self.at >= self.data.len()
    }
}

/// A pattern being written out, and what it holds.
#[derive(Default)]
pub struct Pattern {
    pub text: String,
    pub groups: u32,
    /// Groups closed so far, which a backreference may name.
    pub closed: Vec<u32>,
    pub lookaround: bool,
    pub backref: bool,
    /// A quantified body that can match empty, or a capture inside a
    /// quantified body.
    pub loose_loop: bool,
    /// Each node written, by where it stands in `text` (its start and
    /// end): what the model takes as one node, which the pattern must
    /// read as one too (the generator's test).
    pub nodes: Vec<(usize, usize)>,
}

const LETTERS: &[u8] = b"abcAB";

/// Writes an atom or a composite into `p`, its place kept in
/// [`Pattern::nodes`]; whether it can match empty.
pub fn node(b: &mut Bytes, p: &mut Pattern, depth: u32, quantified: bool) -> bool {
    let start = p.text.len();
    let empty = written(b, p, depth, quantified);
    p.nodes.push((start, p.text.len()));
    empty
}

/// Writes one node, its parts through [`node`].
fn written(b: &mut Bytes, p: &mut Pattern, depth: u32, quantified: bool) -> bool {
    let kinds = if depth >= MAX_DEPTH { 6 } else { 13 };
    match b.next() % kinds {
        0..=2 => {
            p.text
                .push(char::from(LETTERS[usize::from(b.next()) % LETTERS.len()]));
            false
        }
        3 => {
            p.text.push('.');
            false
        }
        4 => {
            p.text.push('[');
            if b.next() % 3 == 0 {
                p.text.push('^');
            }
            for _ in 0..=b.next() % 3 {
                p.text.push(char::from(b"abc"[usize::from(b.next()) % 3]));
            }
            if b.next() % 4 == 0 {
                p.text.push_str("a-c");
            }
            p.text.push(']');
            false
        }
        5 => {
            p.text
                .push_str(["^", "$", r"\b", r"\B"][usize::from(b.next()) % 4]);
            true
        }
        6 | 7 => {
            let capture = b.next() % 2 == 0;
            p.text.push_str(if capture { "(" } else { "(?:" });
            let index = if capture {
                p.groups += 1;
                if quantified {
                    p.loose_loop = true;
                }
                Some(p.groups)
            } else {
                None
            };
            let empty = node(b, p, depth + 1, quantified);
            p.text.push(')');
            p.closed.extend(index);
            empty
        }
        8 => {
            // An alternation, always a group of its own: in a sequence
            // unwrapped, `x|\b` then `y` reads as `x|\by`, not as what
            // this models, and its alternatives' emptiness with it (the
            // heavy run of 231dd75: `(?:.a|\b|[bc].)?`, whose body can
            // match empty, held to the regex crate's empty iteration).
            p.text.push_str("(?:");
            let mut empty = false;
            for i in 0..2 + b.next() % 2 {
                if i > 0 {
                    p.text.push('|');
                }
                empty |= node(b, p, depth + 1, quantified);
            }
            p.text.push(')');
            empty
        }
        9 => {
            let mut empty = true;
            for _ in 0..2 + b.next() % 3 {
                empty &= node(b, p, depth + 1, quantified);
            }
            empty
        }
        10 | 11 => {
            // A quantified body, always a group so that the quantifier
            // reads as one.
            p.text.push_str("(?:");
            let body_empty = node(b, p, depth + 1, true);
            p.text.push(')');
            if body_empty {
                p.loose_loop = true;
            }
            let (m, n) = (u32::from(b.next() % 3), u32::from(b.next() % 3));
            let min = match b.next() % 6 {
                0 => {
                    p.text.push('*');
                    0
                }
                1 => {
                    p.text.push('+');
                    1
                }
                2 => {
                    p.text.push('?');
                    0
                }
                3 => {
                    let _ = write!(p.text, "{{{m}}}");
                    m
                }
                4 => {
                    let _ = write!(p.text, "{{{m},}}");
                    m
                }
                _ => {
                    let _ = write!(p.text, "{{{m},{}}}", m + n);
                    m
                }
            };
            if b.next() % 3 == 0 {
                p.text.push('?');
            }
            min == 0 || body_empty
        }
        _ => {
            if b.next() % 3 == 0
                && let Some(&g) = p.closed.get(usize::from(b.next()) % p.closed.len().max(1))
            {
                p.backref = true;
                let _ = write!(p.text, r"\{g}");
                return true;
            }
            p.lookaround = true;
            p.text
                .push_str(["(?=", "(?!", "(?<=", "(?<!"][usize::from(b.next()) % 4]);
            node(b, p, depth + 1, quantified);
            p.text.push(')');
            true
        }
    }
}

/// A subject: a few letters, or a long run with an ending that may fail.
pub fn subject(b: &mut Bytes) -> String {
    if b.next() % 8 == 0 {
        let n = 200 + usize::from(b.next()) * 8;
        let mut s = "a".repeat(n);
        s.push(char::from(LETTERS[usize::from(b.next()) % LETTERS.len()]));
        return s;
    }
    (0..b.next() % 16)
        .map(|_| char::from(LETTERS[usize::from(b.next()) % LETTERS.len()]))
        .collect()
}
