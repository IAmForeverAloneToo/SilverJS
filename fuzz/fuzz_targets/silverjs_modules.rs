//! Module graphs with cycles, top-level await and throws (J4.7b, the
//! lead's): any bytes make a graph of up to six modules (module_model's
//! `graph`), each evaluated in turn, the jobs run after each; the
//! engine's log (which code started and ended, in what order) and how
//! each evaluation's promise ended must be the model's, which follows the
//! specification's algorithm (section 16.2.1.5.3) apart from the engine.
//! A difference, a panic or a hang is a finding.

#![no_main]

#[path = "deadline.rs"]
mod deadline;

#[allow(dead_code)]
mod module_model;

use libfuzzer_sys::fuzz_target;
use module_model::Module;
use silverjs::PromiseState;
use silverjs::agent::{Agent, AgentOptions, Outcome};

/// The engine's run of a graph, modules named `./m<i>.js` (the embedder
/// here maps each request to its module: the engine fetches nothing).
fn engine(g: &[Module]) -> deadline::Run<(Vec<String>, Vec<String>)> {
    let mut agent = Agent::new(AgentOptions::default());
    deadline::watch(&mut agent, u32::MAX, |agent| {
        agent.scope(|scope| {
            let _ = scope.run_script("globalThis.log = [];");
            let mut mods = Vec::new();
            for i in 0..g.len() {
                match scope.compile_module(&module_model::source(g, i), &format!("./m{i}.js")) {
                    Ok(m) => mods.push(m),
                    Err(_) => return (vec!["did not compile".to_owned()], Vec::new()),
                }
            }
            let mut ends = Vec::new();
            for &m in &mods {
                let linked = scope.link_module(m, |_, _, request| {
                    let j: usize = request
                        .specifier
                        .trim_start_matches("./m")
                        .trim_end_matches(".js")
                        .parse()
                        .unwrap_or(0);
                    Ok(mods[j])
                });
                if linked.is_err() {
                    ends.push("did not link".to_owned());
                    continue;
                }
                let end = match scope.evaluate_module(m) {
                    Ok(p) => match scope.promise_state(p) {
                        Some((PromiseState::Fulfilled, _)) => "fulfilled".to_owned(),
                        Some((PromiseState::Rejected, e)) => {
                            format!("rejected {}", scope.to_text(e).unwrap_or_default())
                        }
                        _ => "pending".to_owned(),
                    },
                    Err(_) => "threw".to_owned(),
                };
                ends.push(end);
            }
            let log = match scope.run_script("log.join()") {
                Ok(Outcome::Value(v)) => scope.to_text(v).unwrap_or_default(),
                _ => String::new(),
            };
            let log = log
                .split(',')
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            (log, ends)
        })
    })
}

fuzz_target!(|data: &[u8]| {
    deadline::begin();
    let g = module_model::graph(data);
    let want = module_model::run(&g);
    let Some(got) = engine(&g).in_time() else {
        return;
    };
    assert_eq!(got, want, "graph {g:?}");
});
