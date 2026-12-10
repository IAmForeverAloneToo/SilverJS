//! A fuzz input's wall-clock deadline (the lead, 2026-12-09): the
//! agent's interrupt hook stops a run at its step budget, and the agent's
//! own deadline ([`Agent::set_deadline`], checked where the hook is asked
//! and after every collection) once the input has run for [`DEADLINE`],
//! so that a slow input ends as a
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
//! mismatch. A run under [`watch`] gives its value only as the target
//! says it wants it, [`Run::in_time`] to compare it or [`Run::any`]
//! otherwise, so that no target can compare a late run by forgetting a
//! flag (heavy's red, 48443268902: silverjs_gc did).

use std::cell::Cell;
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

/// What a run under [`watch`] came to, and whether the deadline stopped
/// it. Its value is had only by saying how it is wanted.
#[must_use = "take the run's value by `in_time` (to compare it) or `any`"]
pub struct Run<T> {
    value: T,
    late: bool,
}

impl<T> Run<T> {
    /// The run's value, or `None` if the deadline stopped it: what a
    /// target that compares the run (with another run, or a model) takes,
    /// skipping the input on `None`.
    #[allow(dead_code)]
    pub fn in_time(self) -> Option<T> {
        (!self.late).then_some(self.value)
    }

    /// The run's value, whatever stopped it: for a target that compares
    /// nothing (the run must not panic, or must stay within its heap).
    #[allow(dead_code)]
    pub fn any(self) -> T {
        self.value
    }
}

/// Runs `f` on `agent` with its interrupt hook and deadline set: the run
/// stops after `budget` times 10,000 steps (the hook, asked every
/// [`CHECK_EVERY`] steps), or at the deadline counted from [`begin`] (the
/// agent's, which a heap verified at every collection under stress needs:
/// 1,000 steps there took 13 s, heavy's red 48443268902). A run that
/// returns past the deadline is late.
pub fn watch<T>(agent: &mut Agent, budget: u32, f: impl FnOnce(&mut Agent) -> T) -> Run<T> {
    let began = BEGAN.with(Cell::get).unwrap_or_else(Instant::now);
    let at = began + DEADLINE;
    let budget = budget.saturating_mul(CALLS_PER_BUDGET);
    agent.set_interrupt_every(CHECK_EVERY);
    agent.set_deadline(Some(at));
    let mut calls = 0u32;
    agent.set_interrupt(Some(Box::new(move || {
        calls = calls.saturating_add(1);
        calls > budget
    })));
    let value = f(agent);
    Run {
        value,
        late: Instant::now() >= at,
    }
}
