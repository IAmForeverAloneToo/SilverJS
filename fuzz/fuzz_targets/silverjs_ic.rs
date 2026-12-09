//! Any bytes, run as a script twice, with the inline caches on and off
//! (J6b): the two runs must come to the same outcome and the same text.
//! The caches change no step count and no allocation on the heap, so
//! the budget and the collections fall at the same points in both. A
//! run that reached the stack's limit is not compared: the caches' Rust
//! frames are not the generic path's, so the depth may differ. The
//! script may collect (`gc()`) where it likes. The step budget stops
//! both runs at the same step; an input the wall-clock deadline stopped
//! (`deadline.rs`, a backstop) is skipped, never a mismatch.

#![no_main]

#[path = "deadline.rs"]
mod deadline;

use libfuzzer_sys::fuzz_target;
use silverjs::agent::{Agent, AgentOptions, Outcome, PropertyDescriptor, Scope};
use silverjs::{JsResult, Thrown};

/// The interrupt hook's calls a run may take (each 10,000 steps): as few
/// as `silverjs_gc`'s, since each input runs twice and these builds
/// verify the heap at every collection. At 100, a loop making a string
/// a step ran past heavy's 30 s an input (run 48256706057).
const BUDGET: u32 = 8;
const HEAP_LIMIT: usize = 64 << 20;

fn install<'s>(scope: &mut Scope<'s>) -> JsResult<'s, ()> {
    let Ok(global) = scope.global_object() else {
        return Err(Thrown::Terminated);
    };
    let gc = scope.native_function("gc", 0, |scope, _, _| {
        scope.collect();
        Ok(scope.undefined())
    })?;
    let key = scope.key("gc");
    scope.define_property(global, key, PropertyDescriptor::data(gc));
    Ok(())
}

/// The script's outcome as text, with the caches `ics`; `late` says
/// whether the deadline stopped a run of the input.
fn run(source: &str, ics: bool, late: &deadline::Late) -> String {
    let mut agent = Agent::new(AgentOptions {
        heap_limit: HEAP_LIMIT,
        ..AgentOptions::default()
    });
    agent.set_inline_caches(ics);
    agent.set_random_seed(0x5eed);
    deadline::interrupt(&mut agent, BUDGET, late);
    agent.scope(|scope| {
        if install(scope).is_err() {
            return "no realm".into();
        }
        match scope.run_script(source) {
            Ok(Outcome::Value(v)) => format!("value {}", text(scope, v)),
            Ok(Outcome::Threw(v)) => format!("threw {}", text(scope, v)),
            Ok(Outcome::Terminated) => "terminated".into(),
            Err(e) => format!("syntax {e}"),
        }
    })
}

fn text<'s>(scope: &mut Scope<'s>, v: silverjs::agent::Local<'s>) -> String {
    match scope.to_text(v) {
        Ok(t) => t,
        Err(_) => "(text threw)".into(),
    }
}

fuzz_target!(|data: &[u8]| {
    deadline::begin();
    let source = String::from_utf8_lossy(data);
    let late = deadline::Late::default();
    let off = run(&source, false, &late);
    let on = run(&source, true, &late);
    if late.get() || off.contains("call stack") || on.contains("call stack") {
        return;
    }
    assert_eq!(on, off, "caches on and off differ");
});
