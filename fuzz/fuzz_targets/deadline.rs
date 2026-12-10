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

/// The steps between two calls of the hook: a tenth of the agent's
/// default, since a step can cost milliseconds in these builds (an
/// object of a hundred keys frozen at every turn of a loop took five
/// seconds a 10,000 steps, heavy's run 48296307178), and the deadline
/// acts only when the hook is asked.
const CHECK_EVERY: u32 = 1_000;
/// The calls of the hook a budget's one stands for: budgets are counted
/// in 10,000 steps, the agent's default interval.
const CALLS_PER_BUDGET: u32 = 10_000 / CHECK_EVERY;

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

/// Sets `agent`'s interrupt hook: the run stops after `budget` times
/// 10,000 steps, or at the deadline counted from [`begin`], which then
/// sets `late`. The hook is asked every [`CHECK_EVERY`] steps.
pub fn interrupt(agent: &mut Agent, budget: u32, late: &Late) {
    let began = BEGAN.with(Cell::get).unwrap_or_else(Instant::now);
    let flag = late.clone();
    let budget = budget.saturating_mul(CALLS_PER_BUDGET);
    agent.set_interrupt_every(CHECK_EVERY);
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
