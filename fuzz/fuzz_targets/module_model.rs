//! A model of module evaluation with top-level await (ECMA-262 section
//! 16.2.1.5.3), written from the specification alone, for checking the
//! engine against: the order modules run and finish in, and how each
//! evaluation's promise ends. Plain Rust, no engine code: the silverjs
//! fuzz target `silverjs_modules` and a test of the engine use it.
//!
//! A graph is modules 0 to n - 1, each importing some of the others (a
//! cycle is allowed). A module's code logs `s<i>` when it starts and
//! `x<i>` when it ends; it may await once between, and may throw before
//! or after that point. Each module is evaluated in turn (0 first), the
//! jobs run after each, as an embedder would.

use std::collections::VecDeque;

/// Where a module's code throws, if it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Throw {
    None,
    Before,
    After,
}

/// One module of a graph.
#[derive(Debug, Clone)]
pub struct Module {
    pub imports: Vec<usize>,
    pub awaits: bool,
    pub throws: Throw,
}

/// A graph from bytes: each byte pair a module's flags and its imports'
/// bit mask, at most six modules.
pub fn graph(data: &[u8]) -> Vec<Module> {
    let n = 1 + usize::from(data.first().copied().unwrap_or(0) % 6);
    (0..n)
        .map(|i| {
            let flags = data.get(1 + 2 * i).copied().unwrap_or(0);
            let mask = data.get(2 + 2 * i).copied().unwrap_or(0);
            Module {
                imports: (0..n).filter(|&j| j != i && mask & (1 << j) != 0).collect(),
                awaits: flags & 1 != 0,
                throws: match (flags >> 1) % 8 {
                    0 => Throw::Before,
                    1 => Throw::After,
                    _ => Throw::None,
                },
            }
        })
        .collect()
}

/// A module's source: its imports (each `./m<j>.js`), then its code.
pub fn source(g: &[Module], i: usize) -> String {
    let m = &g[i];
    let mut s = String::new();
    for j in &m.imports {
        s.push_str(&format!("import './m{j}.js';\n"));
    }
    s.push_str(&format!("globalThis.log.push('s{i}');\n"));
    let throw = format!("throw 'e{i}';\n");
    if m.throws == Throw::Before {
        s.push_str(&throw);
    }
    if m.awaits {
        s.push_str("await 0;\n");
    }
    if m.throws == Throw::After {
        s.push_str(&throw);
    }
    s.push_str(&format!("globalThis.log.push('x{i}');\n"));
    s
}

/// What the model gives: the log, and how each evaluation's promise
/// ended ("fulfilled", "rejected e<i>" or "pending"), in the order the
/// modules were evaluated.
pub fn run(g: &[Module]) -> (Vec<String>, Vec<String>) {
    let mut m = Model::new(g);
    let mut ends = Vec::new();
    for i in 0..g.len() {
        let p = m.evaluate(i);
        m.drain();
        ends.push(match &m.promises[p] {
            P::Pending => "pending".to_owned(),
            P::Fulfilled => "fulfilled".to_owned(),
            P::Rejected(e) => format!("rejected {e}"),
        });
    }
    (m.log, ends)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Linked,
    Evaluating,
    EvaluatingAsync,
    Evaluated,
}

#[derive(Debug, Clone)]
enum P {
    Pending,
    Fulfilled,
    Rejected(String),
}

/// A job: an await's resumption, or a module's code's promise settled.
#[derive(Debug, Clone)]
enum Job {
    Resume(usize),
    Settled(usize, Result<(), String>),
}

#[derive(Debug, Clone)]
struct Record {
    status: Status,
    dfs_index: usize,
    dfs_ancestor: usize,
    pending: usize,
    async_order: Option<u64>,
    /// [[AsyncEvaluation]]: set when it begins to wait, cleared when its
    /// code's promise is fulfilled (AsyncModuleExecutionFulfilled).
    async_evaluation: bool,
    parents: Vec<usize>,
    cycle_root: Option<usize>,
    error: Option<String>,
    capability: Option<usize>,
}

struct Model<'a> {
    g: &'a [Module],
    r: Vec<Record>,
    promises: Vec<P>,
    jobs: VecDeque<Job>,
    log: Vec<String>,
    count: u64,
}

impl<'a> Model<'a> {
    fn new(g: &'a [Module]) -> Model<'a> {
        Model {
            g,
            r: vec![
                Record {
                    status: Status::Linked,
                    dfs_index: 0,
                    dfs_ancestor: 0,
                    pending: 0,
                    async_order: None,
                    async_evaluation: false,
                    parents: Vec::new(),
                    cycle_root: None,
                    error: None,
                    capability: None,
                };
                g.len()
            ],
            promises: Vec::new(),
            jobs: VecDeque::new(),
            log: Vec::new(),
            count: 0,
        }
    }

    fn promise(&mut self) -> usize {
        self.promises.push(P::Pending);
        self.promises.len() - 1
    }

    fn settle(&mut self, p: usize, to: P) {
        if matches!(self.promises[p], P::Pending) {
            self.promises[p] = to;
        }
    }

    /// Evaluate() (16.2.1.5.3).
    fn evaluate(&mut self, i: usize) -> usize {
        let mut module = i;
        if matches!(
            self.r[i].status,
            Status::EvaluatingAsync | Status::Evaluated
        ) && let Some(root) = self.r[i].cycle_root
        {
            module = root;
        }
        if let Some(c) = self.r[module].capability {
            return c;
        }
        let cap = self.promise();
        self.r[module].capability = Some(cap);
        let mut stack = Vec::new();
        match self.inner(module, &mut stack, 0) {
            Ok(_) => {
                if !self.r[module].async_evaluation {
                    self.settle(cap, P::Fulfilled);
                }
            }
            Err(e) => {
                for m in stack {
                    self.r[m].status = Status::Evaluated;
                    self.r[m].error = Some(e.clone());
                }
                self.settle(cap, P::Rejected(e));
            }
        }
        cap
    }

    /// InnerModuleEvaluation.
    fn inner(
        &mut self,
        module: usize,
        stack: &mut Vec<usize>,
        index: usize,
    ) -> Result<usize, String> {
        match self.r[module].status {
            Status::EvaluatingAsync | Status::Evaluated => {
                return match &self.r[module].error {
                    None => Ok(index),
                    Some(e) => Err(e.clone()),
                };
            }
            Status::Evaluating => return Ok(index),
            Status::Linked => {}
        }
        let rec = &mut self.r[module];
        rec.status = Status::Evaluating;
        rec.dfs_index = index;
        rec.dfs_ancestor = index;
        rec.pending = 0;
        let mut index = index + 1;
        stack.push(module);
        for required in self.g[module].imports.clone() {
            index = self.inner(required, stack, index)?;
            let mut required = required;
            if self.r[required].status == Status::Evaluating {
                self.r[module].dfs_ancestor = self.r[module]
                    .dfs_ancestor
                    .min(self.r[required].dfs_ancestor);
            } else {
                required = self.r[required].cycle_root.unwrap_or(required);
                if let Some(e) = &self.r[required].error {
                    return Err(e.clone());
                }
            }
            if self.r[required].async_order.is_some() {
                self.r[module].pending += 1;
                self.r[required].parents.push(module);
            }
        }
        if self.r[module].pending > 0 || self.g[module].awaits {
            self.count += 1;
            self.r[module].async_order = Some(self.count);
            self.r[module].async_evaluation = true;
            if self.r[module].pending == 0 {
                self.execute_async(module);
            }
        } else {
            self.execute_sync(module)?;
        }
        if self.r[module].dfs_ancestor == self.r[module].dfs_index {
            while let Some(done) = stack.pop() {
                self.r[done].status = if self.r[done].async_evaluation {
                    Status::EvaluatingAsync
                } else {
                    Status::Evaluated
                };
                self.r[done].cycle_root = Some(module);
                if done == module {
                    break;
                }
            }
        }
        Ok(index)
    }

    /// A module's code that does not await, run to its end.
    fn execute_sync(&mut self, i: usize) -> Result<(), String> {
        self.log.push(format!("s{i}"));
        if self.g[i].throws != Throw::None {
            return Err(format!("e{i}"));
        }
        self.log.push(format!("x{i}"));
        Ok(())
    }

    /// ExecuteAsyncModule: its code run to its await (or its throw),
    /// the rest as jobs.
    fn execute_async(&mut self, i: usize) {
        self.log.push(format!("s{i}"));
        match (self.g[i].throws, self.g[i].awaits) {
            // Its promise is rejected at once: the reaction queued.
            (Throw::Before, _) => self.jobs.push_back(Job::Settled(i, Err(format!("e{i}")))),
            // `await 0`: the resumption queued at once.
            (_, true) => self.jobs.push_back(Job::Resume(i)),
            // Waiting only for others: its code runs to its end.
            (Throw::After, false) => self.jobs.push_back(Job::Settled(i, Err(format!("e{i}")))),
            (Throw::None, false) => {
                self.log.push(format!("x{i}"));
                self.jobs.push_back(Job::Settled(i, Ok(())));
            }
        }
    }

    fn drain(&mut self) {
        while let Some(job) = self.jobs.pop_front() {
            match job {
                Job::Resume(i) => {
                    if self.g[i].throws == Throw::After {
                        self.jobs.push_back(Job::Settled(i, Err(format!("e{i}"))));
                    } else {
                        self.log.push(format!("x{i}"));
                        self.jobs.push_back(Job::Settled(i, Ok(())));
                    }
                }
                Job::Settled(i, Ok(())) => self.fulfilled(i),
                Job::Settled(i, Err(e)) => self.rejected(i, e),
            }
        }
    }

    /// AsyncModuleExecutionFulfilled.
    fn fulfilled(&mut self, module: usize) {
        if self.r[module].status == Status::Evaluated {
            return;
        }
        self.r[module].async_order = None;
        self.r[module].async_evaluation = false;
        self.r[module].status = Status::Evaluated;
        if let Some(c) = self.r[module].capability {
            self.settle(c, P::Fulfilled);
        }
        let mut list = Vec::new();
        self.gather(module, &mut list);
        list.sort_by_key(|&m| self.r[m].async_order.unwrap_or(u64::MAX));
        for m in list {
            if self.r[m].status == Status::Evaluated {
                continue;
            }
            if self.g[m].awaits {
                self.execute_async(m);
                continue;
            }
            match self.execute_sync(m) {
                Ok(()) => {
                    self.r[m].status = Status::Evaluated;
                    self.r[m].async_order = None;
                    self.r[m].async_evaluation = false;
                    if let Some(c) = self.r[m].capability {
                        self.settle(c, P::Fulfilled);
                    }
                }
                Err(e) => self.rejected(m, e),
            }
        }
    }

    /// GatherAvailableAncestors.
    fn gather(&mut self, module: usize, list: &mut Vec<usize>) {
        for m in self.r[module].parents.clone() {
            if list.contains(&m) {
                continue;
            }
            let root = self.r[m].cycle_root.unwrap_or(m);
            if self.r[root].error.is_some() {
                continue;
            }
            self.r[m].pending = self.r[m].pending.saturating_sub(1);
            if self.r[m].pending == 0 {
                list.push(m);
                if !self.g[m].awaits {
                    self.gather(m, list);
                }
            }
        }
    }

    /// AsyncModuleExecutionRejected.
    fn rejected(&mut self, module: usize, e: String) {
        if self.r[module].status == Status::Evaluated {
            return;
        }
        self.r[module].error = Some(e.clone());
        self.r[module].status = Status::Evaluated;
        self.r[module].async_order = None;
        if let Some(c) = self.r[module].capability {
            self.settle(c, P::Rejected(e.clone()));
        }
        for m in self.r[module].parents.clone() {
            self.rejected(m, e.clone());
        }
    }
}
