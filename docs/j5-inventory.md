# J5.1: what Silver's QuickJS backend asks of its engine

The inventory J5.1 starts with (the lead, 2026-12-05: a list, no code):
every native Silver's `js` crate installs on QuickJS-ng, by area, and
every engine capability they use, with how many natives need each and
whether SilverJS's embedding API has it. Read from Silver-Browser at
cd79b99ca; paths are under its `crates/js/src/`.

## The natives: 396

Every native is a plain function (`Function::new`): there are no engine
classes, no objects with Rust state and no Rust getters or setters.
Every class, getter and setter of the web platform is JavaScript in
`quickjs/bootstrap*.js`, calling the natives. 393 of them are fields of
the `natives` object the bootstrap is given (`quickjs/dom.rs:1601`),
with five plain fields beside them (`secure`, `realmKind`,
`workerName`, `traceNulls`, `wasmModuleLimit`); the bootstrap names
those 398 and nothing else. Three more stand apart: the current window
(`quickjs.rs:465`) and `import.meta`'s `resolve` and `settle`
(`quickjs/modules.rs:370`, `:679`).

| Area | Natives | Where |
|---|---|---|
| DOM | 306 | `dom.rs`'s table (323 rows, `dom.rs:251-1321`, installed by one loop) less its events: tree, nodes, parsing and ranges 110; frames, windows, history, workers and ports 38; CSS, layout and geometry 34; forms 34; URL, fetch, encoding, cookies and CSP 29; custom elements 17; storage, IndexedDB and caches 14; timers and navigator 13; observers 9; media, canvas, GPU and audio 8 |
| Events | 17 | the table's event rows (path, retargeting, focus, activation, top layer); dispatch is JavaScript |
| wasm | 28 | `wasm.rs`: 12 for modules and instances, 16 for `Memory`, `Table` and `Global` |
| Intl | 27 | `intl.rs` 24, `intl_text.rs` 3 |
| Other | 8 | `title`, `setTitle`, `wallClock`, `chunk`, `cloneKind`, `describe`, `reportError`, `evaluate` |
| Frames | 6 | `frameWindow`, `entryFrame`, `nodeOfAgent`, `parentFrameElement`, `postAsEntry`, the current window |
| Modules | 3 | `import.meta.resolve`, `import.meta.settle`, `activeScript` |
| Console | 1 | `consoleMessage` |

## The capabilities, and SilverJS's API

| Capability | Natives or sites | SilverJS |
|---|---|---|
| A named native from a Rust closure with its state | 396 | has it (`Scope::native_function`) |
| Numbers, strings and arrays made and read | 396 | has it |
| Booleans and `null` made and read; ToNumber and ToBoolean | about 360 (every table native's answer) | **missing**: no constructor or reader for either, no conversion |
| A TypeError or RangeError thrown; a run stopped | about 380 | has it (`new_error`, `Thrown::Terminated`) |
| A `DOMException` thrown by name; the `DOMException` built-in | 326; the bootstrap needs it as it loads | **missing** |
| JavaScript called from a native | about 330 | has it (`call`, `get_property`) |
| A value held across calls | 18 sites; one object used by about 330 natives | has it (`Global`, `Weak`) |
| Several realms on one heap; the caller's realm; a realm made mid-run | 6 natives and the loader | has it (`new_realm`, `current_realm`, `in_realm`) |
| A global with `window` and `self`, `performance` and `SharedArrayBuffer` taken away | 1 site | has it |
| A classic script run with its URL, from Rust and from a native, its jobs left to the caller | 11 natives and `Realm::run` | **partly**: `run_script_named` drains the jobs; `eval_script` takes no URL; a syntax error comes back as a Rust error, not a thrown value |
| A thrown value's name, message and stack text | 2 natives and every run | has it (the stack's format must be what `parse_stack` reads) |
| An ArrayBuffer over Rust bytes, without a copy | 7 sites, about 7 to 12 natives (the host decides per call) | **missing** |
| An ArrayBuffer's bytes read in place | 1 | **missing** |
| An ArrayBuffer detached | 1 | has it |
| A promise made and settled from Rust | 1 site | **missing** (only `promise_state`) |
| Unhandled rejections tracked | 1 hook | **missing** |
| The script or module running at a given frame | `activeScript`, the sampler | **missing** |
| An interrupt hook (the step budget) | 1 hook; 324 natives check the budget | has it (`set_interrupt`) |
| Jobs run one at a time, the budget checked between, each job's error reported | 3 sites | **partly**: `run_jobs` runs them all and reports only termination |
| Module loading, `import()`, `import.meta`, JSON, CSS and text modules | 2 natives, 5 sites | has it (J4.7) |
| Compiled code serialized and loaded (the bootstrap and its 7 chunks) | `chunk` and every realm | **missing** (compiling from source is the fallback the backend already has) |
| The heap limit changed at run time; a stack limit; memory use; a collection | 0 natives, 6 sites | **partly**: the limit is set once; statistics and collection there |
| Is it a proxy, an error | 1 (`cloneKind`) | **partly**: functions and promises only |
| Built-ins the bootstrap relies on (`toBase64`, `WeakRef`, `captureStackTrace`, `Float16Array` and the like) | the bootstrap | has them, but `atob` and `btoa` |

## The gaps, by how many natives need each (J5.2's order)

1. Booleans and `null`, with ToNumber and ToBoolean: about 360.
2. `DOMException`, thrown by name and as a built-in: 326, and the
   bootstrap cannot load without it.
3. A classic script run with its URL and its jobs left to the caller: 11
   and `Realm::run`.
4. An ArrayBuffer over Rust bytes: about 7 to 12, and 3 task sites.
5. Proxy and error checks: 1.
6. An ArrayBuffer's bytes read in place: 1.
7. Compiled code serialized and loaded: 1, and every realm's bootstrap.
8. The script running at a frame: 1, the promise hook, the sampler.
9. Jobs one at a time: 3 sites.
10. Unhandled rejections tracked: 1 hook.

Then, needed by no native: a promise settled from Rust, the heap limit
changed at run time and a stack limit, and `atob` and `btoa`.

## The skeleton's slice

The real bootstrap (34,859 lines) needs `DOMException` at its line 29
and every one of the 393 natives as it loads, so the skeleton runs a
stub bootstrap of a few lines instead: `console.log("hi"); document.title
= "x"` with three natives, `consoleMessage` (`quickjs.rs:2150`) and
`title` and `setTitle` (`dom.rs:1546-1565`), which reach the host
directly, with no `DOMException` and no booleans. It needs an agent and
a realm, the global's aliases, natives over the host's slot, strings,
numbers and arrays, a call of the bootstrap function and its entries
held, `run_script_named` (its draining is acceptable here), a thrown
value's stack, the interrupt hook, `run_jobs` and the heap's statistics.
After it: the real bootstrap compiled from source, which needs, in this
order, `DOMException` (and `atob`, `btoa`), booleans and `null`, a stub
for every native, then `document` with one table native.
