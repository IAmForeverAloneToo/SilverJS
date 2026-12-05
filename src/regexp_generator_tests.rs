//! `silverjs_regexp`'s generator (fuzz/fuzz_targets/regexp_pattern.rs)
//! against a reading of its patterns of its own (the lead, 2026-12-05,
//! after heavy run 47558504605): every node the generator writes is one
//! node of the pattern as a regex grammar reads it, an alternation
//! loosest, then a sequence, then a quantified atom, so that an
//! alternation written into a sequence is a group of its own and the
//! target's model of a pattern is what the pattern says.

#[path = "../fuzz/fuzz_targets/regexp_pattern.rs"]
#[allow(
    dead_code,
    clippy::indexing_slicing,
    reason = "the fuzz target's generator, read here as it is built there"
)]
mod regexp_pattern;

use regexp_pattern::{Bytes, Pattern, node};

/// A pattern's nodes, by their spans, as the grammar reads them: each
/// atom, quantified atom, group and alternation, and every run of a
/// sequence's elements (a sequence in a sequence reads the same).
struct Reader<'a> {
    text: &'a [u8],
    at: usize,
    spans: Vec<(usize, usize)>,
}

impl Reader<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.get(self.at).copied()
    }

    fn alternation(&mut self) {
        let start = self.at;
        self.sequence();
        let mut alternatives = 1;
        while self.peek() == Some(b'|') {
            self.at += 1;
            self.sequence();
            alternatives += 1;
        }
        if alternatives > 1 {
            self.spans.push((start, self.at));
        }
    }

    fn sequence(&mut self) {
        let mut bounds = vec![self.at];
        while self.peek().is_some_and(|c| c != b'|' && c != b')') {
            self.quantified();
            bounds.push(self.at);
        }
        for (i, &start) in bounds.iter().enumerate() {
            for &end in bounds.iter().skip(i + 2) {
                self.spans.push((start, end));
            }
        }
    }

    fn quantified(&mut self) {
        let start = self.at;
        self.atom();
        let quantifier = match self.peek() {
            Some(b'*' | b'+' | b'?') => {
                self.at += 1;
                true
            }
            Some(b'{') => {
                while self.peek().is_some_and(|c| c != b'}') {
                    self.at += 1;
                }
                self.at += 1;
                true
            }
            _ => false,
        };
        if quantifier && self.peek() == Some(b'?') {
            self.at += 1;
        }
        self.spans.push((start, self.at));
    }

    fn atom(&mut self) {
        let start = self.at;
        match self.peek() {
            Some(b'(') => {
                self.at += 1;
                if self.peek() == Some(b'?') {
                    // `?:`, `?=`, `?!`, `?<=`, `?<!`.
                    while self
                        .peek()
                        .is_some_and(|c| !matches!(c, b':' | b'=' | b'!'))
                    {
                        self.at += 1;
                    }
                    self.at += 1;
                }
                self.alternation();
                assert_eq!(self.peek(), Some(b')'), "a group closes");
                self.at += 1;
            }
            Some(b'[') => {
                while self.peek().is_some_and(|c| c != b']') {
                    self.at += 1;
                }
                self.at += 1;
            }
            Some(b'\\') => {
                self.at += 2;
                while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                    self.at += 1;
                }
            }
            _ => self.at += 1,
        }
        self.spans.push((start, self.at));
    }
}

/// Every node of `text`, read by the grammar.
fn read(text: &str) -> Vec<(usize, usize)> {
    let mut reader = Reader {
        text: text.as_bytes(),
        at: 0,
        spans: Vec::new(),
    };
    reader.alternation();
    assert_eq!(reader.at, text.len(), "{text:?} read to its end");
    reader.spans
}

/// What the generator writes from `data`.
fn generated(data: &[u8]) -> Pattern {
    let mut b = Bytes { data, at: 0 };
    let mut p = Pattern::default();
    node(&mut b, &mut p, 0, false);
    p
}

#[test]
fn each_node_the_regexp_generator_writes_is_one_node_of_the_pattern() {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut alternations = 0;
    for _ in 0..20_000 {
        let data: Vec<u8> = (0..64)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 24) as u8
            })
            .collect();
        let p = generated(&data);
        let nodes = read(&p.text);
        for &(start, end) in &p.nodes {
            assert!(
                nodes.contains(&(start, end)),
                "{:?}: {:?} is not one node of it",
                p.text,
                p.text.get(start..end)
            );
        }
        alternations += usize::from(p.text.contains('|'));
    }
    // The inputs reach what the test is for.
    assert!(alternations > 1_000, "{alternations}");
}

#[test]
fn the_heavy_runs_input_writes_its_alternation_as_a_group() {
    let p = generated(include_bytes!(
        "../fuzz/seeds/silverjs_regexp/heavy-231dd75-alternation-in-sequence"
    ));
    // A sequence of `.`, the alternation and `(?:.)`, quantified.
    assert_eq!(p.text, r"(?:.(?:a|\b|(?:[bc]))(?:.))?");
    // What the bug wrote, read by the grammar: its alternation,
    // `a|\b|(?:[bc])`, is not one node of it.
    let unwrapped = r"(?:.a|\b|(?:[bc])(?:.))?";
    assert_eq!(unwrapped.get(4..17), Some(r"a|\b|(?:[bc])"));
    assert!(!read(unwrapped).contains(&(4, 17)));
}
