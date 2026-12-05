# The micro-benches

SilverJS's speed is measured against QuickJS-ng (the lead's request,
2026-11-20) on a set of micro-benches kept with the workspace's tooling
(silverjs-bench): property get and set on one shape and on four, calls,
closures, a tight numeric loop, array push and index, string
concatenation, string branching, and object allocation churn. Each is
run whole on both engines in seven alternating rounds, and the median of
the ratios (SilverJS's time over QuickJS-ng's) is what counts, its
spread shown beside it.

## The method (the lead's, 2026-11-23)

- Both engines are built with the bench harness's `bench-ship` profile:
  one codegen unit, fat LTO, `opt-level = 3`, panics as in release.
  QuickJS-ng's C is built to match: `/O2` (opt-level 3 through `cc`) and
  `/GL`, MSVC's link-time code generation.
- Why: the default release build (16 codegen units, no LTO) places the
  interpreter's code differently with any edit, and that alone moved the
  medians by up to 40% at J3.3b. The numeric loop measured 1.36 before
  that step and 1.51 after it in the default build, but 2.06 and 1.47
  with one codegen unit, its bytecode and the interpreter's frame the
  same in both.
- A line that moves by more than 10% at a step gets an A/B against the
  step's parent, the same build, alternating (tools/abbench.sh).
- A core operation whose median ratio is over 3x is raised with the lead
  before anything is built on it. The line applies to the baseline below
  from J3.3b on.

## The baseline (J3.3b, b25783e, `bench-ship`)

Two runs of seven rounds each (tools/abbench.sh, 2026-11-23); each run's
median ratio is shown. QuickJS-ng's C is built at `/O2` without LTO:
objects compiled with `/GL` do not link once rustc has bundled them into
an rlib, so the C side has no link-time code generation. The lead kept
this (2026-11-23): QuickJS-ng's hot code is almost all in one
translation unit, quickjs.c, so link-time code generation across units
would gain it little, and building it outside cargo is not worth it.
Read each ratio knowing it may slightly favour SilverJS, whose Rust is
built with fat LTO.

| Bench | SilverJS / QuickJS-ng | |
|---|---|---|
| alloc_churn | 1.85, 1.82 | |
| array_push_index | 2.22, 2.27 | |
| calls | 2.23, 2.24 | |
| closures | 2.91, 2.82 | near the line: J6's |
| numeric_loop | 1.56, 1.53 | |
| prop_mono | 2.07, 2.07 | |
| prop_poly | 1.59, 1.61 | |
| string_branch | 56.9, 55.7 | over the line: the known gap, J6's |
| string_concat | 1.27, 1.26 | |

At J3.4a (its tree against this baseline, the same run) no line moved by
more than 10%.

## Parse and compile (2026-11-26)

Page start-up parses multi-MB bundles, so the lexer, the parser and
the code generator are timed apart from the interpreter: eight real
pages' largest scripts (24 MB, the workspace's corpus), each compiled
as a script five times, median taken, by the parse-only harness built
at the anchor (J3 complete, 2974712) and at the step, run in five
alternating rounds. Any step that changes the lexer, the parser or the
code generator runs it; more than 15% over the anchor needs a named
cause. Once (the lead's request), QuickJS-ng's compile-only eval
(`JS_Eval` with `JS_EVAL_FLAG_COMPILE_ONLY`, parse and bytecode
together, its C at `/O2`) ran beside them.

| Build | Total of the medians |
|---|---|
| anchor 2974712 | 4,042 ms |
| 8bcbe9d (J4.6b) | 4,138 ms (+2.4%) |
| QuickJS-ng | 3,480 ms |

SilverJS over QuickJS-ng is 1.19 on the total, but 1.34 to 1.72 on
seven files of the eight (typically about 1.4); the eighth, adb99bbb,
takes QuickJS-ng 962 ms against SilverJS's 542 and pulls the total
down. The target (the lead's, 2026-11-26), for the speed phase before
Silver Browser switches from QuickJS-ng: lexing, parsing and code
generation at or below 1.0 of QuickJS-ng's compile on each file, with
9351ac9f (601 ms against 348, the widest gap) as the reference file.
No work on it before then.

## Eval setup cost (2026-11-26)

Test262's S7.8.5_A1.1_T2 runs a direct `eval` of a one-character
regexp literal for each of about 65,500 code units. Its loop, run whole
on both engines in seven alternating rounds (the micro-benches' harness
and build): SilverJS 1,348 ms, QuickJS-ng 261 ms, 5.18 (spread 4.66 to
5.29), about 20.6 microseconds an eval against 4.0. A speed-phase item
(the lead's, 2026-11-26), with no work on it before then. The regexp
is one character, so the cost is most likely a direct eval's setup
(its source, its context, its compiled unit); not yet profiled.

Profiled (2026-11-26, a sampling profiler kept outside the crate, in the
workspace's scratch: it suspends the thread and names addresses with
dbghelp, which SilverJS's safe Rust has no business doing), most of it
was not eval's own but every compile's: the same tiny source (`/a/`
and its like, 65,536 of them) through each path, microseconds an item,
five alternating rounds, SilverJS against QuickJS-ng:

| Path | Before J4.6x | After J4.6x | After J4.6y |
|---|---|---|---|
| compile only | 6.50 / 3.95 = 1.65 | 2.47 / 3.39 = 0.73 | 2.67 / 4.25 = 0.63 |
| a script (`run_script`, `JS_Eval`) | 13.47 / 4.77 = 2.82 | 6.64 / 3.89 = 1.71 | 6.56 / 4.35 = 1.51 |
| `new Function` | 38.47 / 7.38 = 5.21 | 17.72 / 6.67 = 2.66 | 18.28 / 6.45 = 2.84 |
| indirect eval | 14.46 / 4.17 = 3.47 | 8.39 / 3.72 = 2.25 | 8.07 / 4.25 = 1.90 |
| direct eval, global code | 15.36 / 3.93 = 3.90 | 9.02 / 3.21 = 2.81 | 8.06 / 4.75 = 1.70 |
| direct eval, in a function | 17.41 / 3.89 = 4.48 | 10.45 / 3.36 = 3.11 | 9.14 / 3.82 = 2.39 |

J4.6x took out a parse's fixed cost: each parser made, zeroed and
walked a 4,096-slot name cache (64 KB), 28% of a tiny script's run,
and the AST's vectors grew a node at a time for a short source. What
is left of the script path is the regexp's own making (about 30%,
which QuickJS-ng pays as well) and each compiled unit's install, kept
for the agent's life (the next step drops units nothing refers to).

J4.6y drops the units nothing refers to, so 65,536 evals no longer
keep 65,536 units (and their strings) alive. Its column was run while
the machine was in use, and QuickJS-ng's times moved by up to half, so
its ratios flatter it: SilverJS's own times are the measure, direct
eval 9.02 to 8.06 (-11%), in a function 10.45 to 9.14 (-13%),
indirect eval 8.39 to 8.07 (-4%), the rest within noise.

## Global names' hash (2026-11-26)

A speed-phase item (the lead's): a global binding is looked up by its
name through the standard library's SipHash, about 9% of the eval
loop above (whose loop alone is 4.75 of QuickJS-ng's). Pages choose
these names, so whatever replaces it stays a keyed hash, resistant to
flooding (HashDoS).

## Lines near the anchor's limit (from 2026-12-05)

The lead's watch: `prop_mono` and `array_push_index` sat 11 to 12% over
the anchor (2974712) for several steps, near the 15% line. Each pushed
step adds a row: SilverJS's ratio to QuickJS-ng against the anchor's,
the median of five interleaved pairs, with the next-highest line. A
line that climbs more than 3 points across steps gets its cause found
before the next step goes on.

| Step | prop_mono | array_push_index | Next-highest |
|---|---|---|---|
| J4.6x | not run (parse-only step) | not run | |
| J4.6y | +7% | +9% | prop_poly +11% (the machine in use: a second pass) |
| J4.6e | +8% | +11% | prop_poly +7% |
| J4.6f | +11% | +12% | string_branch +6% |
| J4.7a | +7% | +8% | calls +7%, prop_poly +7% |
| J4.7b | +3% | +4% | calls +4% (closures had climbed to +14%: the job runner's module path inlined; made cold, +1%) |
| J4.7c | +9% | +9% | calls +9%; the three 4 to 6 points over J4.7b (perf item below) |
| J4.8 | +10% | +8% | prop_poly +8% (layout, as J4.7c's; the dispatch prologue's step next) |
| J4.9 | -2% (aligned -10%) | +0% (aligned -1%) | the highest: string_branch, -2% (aligned +1%, ten rounds); every line at or under the anchor in both layouts |

### Perf item (J4.7c, for the cleanup step after modules)

J4.7c left `prop_mono`, `array_push_index` and `calls` 4 to 6 points
over J4.7b (paired against J4.7b's own build bba5ba2: about +5%, +4%
and +2%), though none of them runs a module, an `import()` or
`import.meta`. Two causes are ruled out by A/B (five interleaved
rounds each, all built from the same path): the two new instructions'
arms in the interpreter's loop (folded into an existing arm: no
change), and the `Vm` growing by a pointer (the module host put inside
an existing box, `Vm` the size of J4.7b's: no change). Suspected: code
layout or inlining moved by the new code outside the loop (the module
host's functions, the job runner's wider module check), as with J4.7b's
closures rise. The lead time-boxed the chase (2026-12-05): it is fixed
in the cleanup step, not in J4.7c.

Found (J4.8): layout. A sampling profile of J4.7b and J4.7c gives the
same functions in the same shares, J4.7c's extra time all in the
interpreter loop's dispatch block, whose code (dumpbin of both builds)
is 0x20 bytes longer with one more spill of the instruction's pc and
starts at another 64-byte offset. Built with every function and every
block not fallen into aligned (`-align-all-functions=6`,
`-align-all-nofallthru-blocks=5`), J4.7b's own code runs as J4.7c's
does (`prop_mono` +10% against +1% unaligned), and the two aligned
builds are within 1 to 3 points of each other. The lead accepted J4.7c
on that evidence (2026-12-05). The cure is the dispatch block itself:
it reloads the agent, recomputes the current realm's and the top
frame's addresses and stores the pc at every instruction; a step of its
own makes it lean, its bar every micro-bench at or under the anchor in
both layouts.
