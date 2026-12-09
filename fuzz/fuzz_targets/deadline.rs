//! A fuzz input's wall-clock deadline (the lead, 2026-12-09): the
//! agent's interrupt hook stops a run at its step budget, or once the
//! input has run for [`DEADLINE`], so that a slow input ends as a
//! terminated run well inside the fuzzer's own limit on an input
//! (heavy's 30 s) instead of being reported as a hang. These builds
//! verify the heap at every collection, which makes a loop that
//! allocates as it goes far slower than its step count says.
//!
//! The time counts from [`begin`], the first thing a target does with an
//! input: before its agents are made, since a process's first agent
//! takes seconds there (its realm's code compiled once a process).
//!
//! The step budget stops a run where it always does; the deadline is a
//! backstop. A target that compares a run with something else (the
//! caches on and off, a model of what the script must give) compares
//! nothing for an input the deadline stopped: it is skipped, not a
//! mismatch.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use silverjs::agent::Agent;

/// How long one input's runs may take in all.
pub const DEADLINE: Duration = Duration::from_secs(10);

thread_local! {
    /// When the input being run began.
    static BEGAN: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Marks the input's start: the first thing a target does with it.
pub fn begin() {
    BEGAN.with(|b| b.set(Some(Instant::now())));
}

/// Whether the deadline stopped a run of the input.
#[derive(Clone, Default)]
pub struct Late(Rc<Cell<bool>>);

impl Late {
    /// The deadline stopped a run.
    #[allow(dead_code)]
    pub fn get(&self) -> bool {
        self.0.get()
    }
}

/// Sets `agent`'s interrupt hook: the run stops after `budget` calls of
/// it (one each 10,000 steps), or at the deadline counted from
/// [`begin`], which then sets `late`.
pub fn interrupt(agent: &mut Agent, budget: u32, late: &Late) {
    let began = BEGAN.with(Cell::get).unwrap_or_else(Instant::now);
    let flag = late.clone();
    let mut calls = 0u32;
    agent.set_interrupt(Some(Box::new(move || {
        calls = calls.saturating_add(1);
        if began.elapsed() >= DEADLINE {
            flag.0.set(true);
            return true;
        }
        calls > budget
    })));
}
