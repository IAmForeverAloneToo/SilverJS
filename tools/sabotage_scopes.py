"""SilverJS's sabotage of the J4.6e scope rules: a function body's own
variable environment when its parameters hold expressions, a direct
eval's `var arguments` in those parameters, and Annex B functions in
eval code; and the cap on units held at once (J4.6y's, out of memory
past it). Each break undoes one rule; the reference browser's probe
test, or the cap's test, must then fail. One break at a time,
restored byte for byte. Prints which tests each break fails, then every
one of those tests no break failed (which must be none).

    python -I tools/sabotage_scopes.py <repository root>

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
S = 'src/compiler/scope.rs'
# At most five cases a step, on the checks that guard correctness (the
# lead, 2026-11-25).
cases = [
    # A function whose parameters hold expressions gets a body scope.
    (S, '        let body = has_parameter_expressions(ast, f)\n',
     '        let body = (false && has_parameter_expressions(ast, f))\n'),
    # A body `var` of a parameter's name starts with its value.
    ('src/compiler/codegen/mod.rs', '            if shared {\n                copies.push',
     '            if false && shared {\n                copies.push'),
    # An eval's `var arguments` in the parameters throws.
    ('src/interp/eval.rs', '            && names.iter().any(|&(n, _)| is(n, "arguments"))\n',
     '            && names.iter().any(|&(n, _)| is(n, "arguments") && false)\n'),
    # An eval's Annex B `var` is set past its block's binding.
    ('src/compiler/codegen/class.rs', '                if out == 0 {', '                if true {'),
    # Units past the cap are out of memory, never a wrapped index (the
    # lead's, 2026-12-05).
    ('src/interp/units.rs', '        if index >= self.vm.unit_cap.min(MAX_UNITS) {',
     '        if false && index >= self.vm.unit_cap.min(MAX_UNITS) {'),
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
FILTERS = ('language_tests::parameter_and_body_scopes_read_as_the_reference_browser_gives_them',
           'interp::units::tests::units_held_past_the_cap_are_a_catchable_out_of_memory')
all_tests = set()
failed_ever = set()
r = subprocess.run(locked('silverjs sabotage scopes list', ['cargo', 'test', '-q', '--lib', '--', '--list']), cwd=root,
                   capture_output=True, text=True, env=env)
for line in r.stdout.splitlines():
    name = line[:-len(': test')]
    if line.endswith(': test') and name in FILTERS:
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
        test = ['cargo', 'test', '-q', '--lib', '--', '--exact', *FILTERS]
        r = subprocess.run(locked(f'silverjs sabotage scopes {n}', test, 900),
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
