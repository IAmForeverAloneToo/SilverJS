//! RegExp matching against an independent model: the bytes make small
//! patterns (literals, `.`, classes, groups, alternation, greedy and lazy
//! quantifiers, anchors, `\b`, lookarounds, backreferences) with flags
//! and subjects, the script runs each with `exec` under the `d` flag, and
//! where the regex crate (a test-only oracle) means the same thing every
//! capture's span must be what it gives. That is a pattern with no
//! lookaround, no backreference and no quantified body that can match
//! empty: the regex crate's leftmost-first matching is a backtracker's,
//! but JavaScript rejects an empty iteration and resets a quantified
//! body's captures, and the regex crate does neither. Every case must
//! run without a throw (each pattern is valid) and without a panic, to a
//! result or the end of the step budget (the backtracking bound).

#![no_main]

mod regexp_pattern;

use std::cell::Cell;
use std::fmt::Write;
use std::rc::Rc;

use libfuzzer_sys::fuzz_target;
use regexp_pattern::{Bytes, Pattern, node, subject};
use silverjs::agent::{Agent, AgentOptions, Outcome};

/// The cases one input may make.
const MAX_CASES: usize = 8;
/// The interrupt hook's calls a run may take (each 10,000 steps).
const BUDGET: u32 = 300;
/// What the regex crate gives: each group's span as `JSON.stringify`
/// writes the `indices` array, or `-`.
fn oracle(pattern: &str, ignore_case: bool, s: &str) -> Option<String> {
    let re = regex::Regex::new(&format!(
        "{}{pattern}",
        if ignore_case { "(?i)" } else { "" }
    ))
    .ok()?;
    let Some(caps) = re.captures(s) else {
        return Some("-".into());
    };
    let spans: Vec<String> = caps
        .iter()
        .map(|m| m.map_or_else(|| "null".into(), |m| format!("[{},{}]", m.start(), m.end())))
        .collect();
    Some(format!("[{}]", spans.join(",")))
}

fuzz_target!(|data: &[u8]| {
    let mut b = Bytes { data, at: 0 };
    let mut script = String::from(
        "var out = [];\n\
         function f(re, s) { try { var m = re.exec(s); return m ? JSON.stringify(m.indices) : '-'; } \
         catch (e) { return 'throw ' + e.name + ': ' + e.message; } }\n",
    );
    let mut cases = Vec::new();
    while cases.len() < MAX_CASES && !b.done() {
        let mut p = Pattern::default();
        node(&mut b, &mut p, 0, false);
        let flags = b.next();
        let ignore_case = flags & 1 != 0;
        let unicode = flags & 2 != 0;
        let s = subject(&mut b);
        let js_flags = format!(
            "d{}{}",
            if ignore_case { "i" } else { "" },
            if unicode { "u" } else { "" }
        );
        let _ = writeln!(
            script,
            "out.push(f(new RegExp({:?}, {js_flags:?}), {s:?}));",
            p.text
        );
        let expect = if p.lookaround || p.backref || p.loose_loop {
            None
        } else {
            oracle(&p.text, ignore_case, &s)
        };
        cases.push((p.text, js_flags, s, expect));
    }
    if cases.is_empty() {
        return;
    }
    script.push_str("out.join('\\n')");

    let mut agent = Agent::new(AgentOptions::default());
    let calls = Rc::new(Cell::new(0u32));
    let hook = Rc::clone(&calls);
    agent.set_interrupt(Some(Box::new(move || {
        hook.set(hook.get() + 1);
        hook.get() > BUDGET
    })));
    let got = agent.scope(|scope| match scope.run_script(&script) {
        Ok(Outcome::Value(v)) => Some(scope.to_text(v).unwrap_or_default()),
        Ok(Outcome::Threw(e)) => {
            panic!("the script threw {}", scope.to_text(e).unwrap_or_default())
        }
        Ok(Outcome::Terminated) => None,
        Err(e) => panic!("the script did not compile: {e}\n{script}"),
    });
    // The end of the budget is the bound working, not an answer.
    let Some(got) = got else { return };
    let lines: Vec<&str> = got.split('\n').collect();
    assert_eq!(lines.len(), cases.len(), "{got}");
    for ((pattern, flags, s, expect), line) in cases.iter().zip(lines) {
        assert!(
            !line.starts_with("throw"),
            "/{pattern}/{flags} on {s:?}: {line}"
        );
        if let Some(want) = expect {
            assert_eq!(line, want, "/{pattern}/{flags} on {s:?}");
        }
    }
});
