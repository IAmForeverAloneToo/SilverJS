"""SilverJS's sabotage of the cleanup after modules (J4.8): a derived
constructor's return check past its own handlers, `caller` looking
through `call`, a function's `var arguments` as its arguments object,
a parenthesized optional call's receiver, and a return sent into an
async `yield*` awaited first. Each break undoes one; a cleanup test
must then fail. One break at a time, restored byte for byte. Prints
which tests each break fails, then every one of those tests no break
failed.

    python -I tools/sabotage_cleanup.py <repository root>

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
E = 'src/compiler/codegen/expr.rs'
# At most five cases a step, on the checks that guard correctness (the
# lead, 2026-11-25).
cases = [
    # A derived constructor's return check is past its own handlers.
    ('src/interp/mod.rs', '                                top.pc = u32::MAX;\n',
     '                                top.pc = start as u32;\n'),
    # `caller` looks through `Function.prototype.call`.
    ('src/builtins/function.rs', '            super::id_of(super::table::FUNCTION_PROTO, "call"),\n', ''),
    # A function's `var arguments` is its arguments object.
    ('src/compiler/scope.rs', '                b.kind = BindingKind::Arguments;\n',
     '                let _ = b;\n'),
    # `(a?.b)()` calls with `a` as this.
    (E, '                        paren_recv = Some((i - 2, recv));\n',
     '                        let _ = recv;\n'),
    # A return sent into an async `yield*` is awaited first.
    (E, '        self.emit(Op::LdaSmi, &[2]);\n        self.reg_op(Op::TestStrictEq, mode);\n'
        '        self.jump(Op::JumpIfFalse, resumed);\n',
     '        self.jump(Op::Jump, resumed);\n'),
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
FILTERS = ('cleanup_tests::',)
all_tests = set()
failed_ever = set()
r = subprocess.run(locked('silverjs sabotage cleanup list', ['cargo', 'test', '-q', '--lib', '--', '--list']), cwd=root,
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
        r = subprocess.run(locked(f'silverjs sabotage cleanup {n}', test, 900),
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
