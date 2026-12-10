"""SilverJS's sabotage of compiled units as bytes (J5.7b): the reader's
stamp, the validator's rules for units read from bytes (only a loop's
jump goes back, a handler follows what it guards), a frame's registers
charged to the step budget, the compiler's `continue`, which jumps
back as a loop's jump does, and a function's inline-cache slots no
more than its code's bytes (the agent sizes its feedback by them), and
the agent's deadline, checked before the hook and after each
collection. Each break undoes one; a test must then
fail. One break at a time, restored byte for byte. Prints which tests each break fails, then
every one of those tests no break failed.

    python -I tools/sabotage_bytes.py <repository root>

With QUIET_SH set to the path of a quiet-machine script, each build and
test run takes its lock (`bash $QUIET_SH run`) at low priority
(QUIET_LOW=1), one case at a time.
"""
import os
import re
import shutil
import subprocess
import sys

root = sys.argv[1].replace(chr(92), '/').rstrip('/') + '/'
B = 'src/compiler/bytes.rs'
C = 'src/compiler/mod.rs'
G = 'src/compiler/codegen/mod.rs'
I = 'src/interp/mod.rs'
# At most five cases a step, on the checks that guard correctness (the
# lead, 2026-11-25).
cases = [
    # Bytes of another build refused.
    (B, 'if r.bytes()? != STAMP.as_bytes() {', 'if r.bytes()?.is_empty() {'),
    # Only a loop's jump goes back.
    (C, 'if op != Op::JumpLoop && to.is_some_and(|t| t <= from) {',
     'if op == Op::Return && to.is_some_and(|t| t <= from) {'),
    # A handler's code follows what it guards.
    (C, 'if h.start > h.end || h.target < h.end || !starts.contains(&h.target) || bad_context',
     'if h.start > h.end || !starts.contains(&h.target) || bad_context'),
    # A frame's registers charged as steps.
    (I, '        self.charge(regs / REGISTERS_PER_STEP)?;', '        self.charge(0)?;'),
    # A `continue` jumps back as a loop's jump does.
    (G, 'let op = if op == Op::Jump && target.is_some() {',
     'let op = if op == Op::Jump && target.is_some() && op == Op::Return {'),
    # A function's inline-cache slots bounded by its code (J6b1's red).
    (C, 'if f.ic_slots as usize > f.code.len() {', 'if f.ic_slots as usize > usize::MAX - 1 {'),
    # The hook asked at the interval the embedder set (heavy's red,
    # 48296307178).
    (I, '        self.vm.steps = self.vm.steps_per_check;\n', '        self.vm.steps = STEPS_PER_CHECK;\n'),
    # An inline-cache slot named by one site at most (J6b1's GetNamed
    # answered one key with another's slot).
    (C, 'IdxKind::Ic => *value >= i64::from(f.ic_slots) || !ics.insert(*value),',
     'IdxKind::Ic => *value >= i64::from(f.ic_slots),'),
    # The deadline stops a run without asking the hook, and is checked
    # after each collection (heavy's red, 48443268902: 1,000 steps of
    # collections took 13 s between two of the hook's calls).
    (I, '        if self.past_deadline() {\n            return true;\n        }\n', ''),
    ('src/agent.rs', '        if self.vm.past_deadline() {\n            self.vm.steps = 1;\n        }\n', ''),
]

env = dict(os.environ)
quiet = env.get('QUIET_SH')


# Every case's pattern must stand exactly once in its file: a case that
# no longer matches its code would look like a check and prove nothing.
# Checked before any build; any such case fails the pass.
stale = []
for path, a, _ in cases:
    with open(root + path, 'rb') as f:
        text = f.read().decode('utf-8').replace('\r\n', '\n')
    if text.count(a) != 1:
        stale.append(f'{path}: found {text.count(a)} times: {a.strip()[:70]!r}')
if stale:
    print('STALE CASES: each pattern must match its code exactly once', flush=True)
    for line in stale:
        print('  ' + line, flush=True)
    sys.exit(2)


env['QUIET_LOW'] = '1'


def locked(label, cmd, limit=None):
    """`cmd` under the quiet lock of its own, at low priority, and a time
    limit inside the lock: waiting for it is not the run's time."""
    if not quiet:
        return cmd
    inner = ['timeout', str(limit), *cmd] if limit else cmd
    return [shutil.which('bash') or 'bash', quiet, 'run', label, '--', *inner]


# The test every case must fail.
FILTERS = ('compiler_tests::', 'interp_tests::a_loop_of_continues', 'interp_tests::a_large_frame', 'interp_tests::the_interrupt')
all_tests = set()
failed_ever = set()
r = subprocess.run(locked('silverjs sabotage bytes list', ['cargo', 'test', '-q', '--lib', '--', '--list']), cwd=root,
                   capture_output=True, text=True, env=env)
for line in r.stdout.splitlines():
    name = line[:-len(': test')]
    if line.endswith(': test') and name.startswith(FILTERS):
        all_tests.add(name)
print(f'{len(all_tests)} tests', flush=True)
for n, (path, a, b) in enumerate(cases, 1):
    full = root + path
    with open(full, 'rb') as f:
        src = f.read().decode('utf-8')
    if '\r\n' in src:
        a, b = a.replace('\n', '\r\n'), b.replace('\n', '\r\n')
    if src.count(a) != 1:
        sys.exit(f'STALE CASE ({src.count(a)}) {path}: {a.strip()[:70]}')
    shutil.copy(full, full + '.bak')
    with open(full, 'wb') as f:
        f.write(src.replace(a, b).encode('utf-8'))
    try:
        test = ['cargo', 'test', '-q', '--lib', '--', *FILTERS]
        r = subprocess.run(locked(f'silverjs sabotage bytes {n}', test, 900),
                           cwd=root, capture_output=True, text=True, encoding='utf-8',
                           errors='replace', timeout=None if quiet else 900, env=env)
        out = r.stdout + r.stderr
        if quiet and r.returncode == 124:
            out += '\ntest result: TIMEOUT'
    except subprocess.TimeoutExpired:
        out = 'test result: TIMEOUT'
    finally:
        shutil.move(full + '.bak', full)
        os.utime(full)
    if 'test result' not in out and 'could not compile' not in out and r.returncode != 0:
        # The test process died (a stack overflow, an abort): caught.
        print(f'CAUGHT (the tests crashed) {a.strip()[:55]!r}', flush=True)
        continue
    if 'test result' not in out:
        print('DID NOT RUN ' + a.strip()[:60] + ' :: ' + out[-400:].replace('\n', ' '), flush=True)
        continue
    failed = set(re.findall(r'^test (\S+) \.\.\. FAILED', out, re.M))
    failed |= set(re.findall(r'^    (\S+)$', out, re.M)) & all_tests
    failed_ever |= failed
    tag = 'CAUGHT' if (r.returncode != 0 or 'TIMEOUT' in out) else 'MISSED'
    print(f'{tag} {a.strip()[:55]!r} -> {sorted(failed)}', flush=True)
    if not failed:
        print('    no test named; the output ends: ' + out[-300:].replace('\n', ' '), flush=True)
print('never failed:', sorted(all_tests - failed_ever), flush=True)
