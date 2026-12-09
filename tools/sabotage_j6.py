"""SilverJS's sabotage of J6, the engine made fast and small, a step's
cases added as it lands. J6.0: a concatenation into a new buffer copies
each side where it lies (a window's offset in its buffer, Latin-1
widened into UTF-16, a Latin-1 slice copied whole). Each break undoes
one; a test must then fail. J6a: shapes (a transition found by key and
attributes, a property lost last going back to the shape before, a dead
shape forgotten by its parent, keys in the order added, the slots past
the inline ones). J6b: inline caches (the epoch bumped when a watched
object gains a key or changes its prototype, a prototype's property
read only for the prototype it was found through, a root of their own
for the kinds whose keys are not their shape's, the feedback swept of
what a collection freed). J6b2: writes, additions, polymorphic and
megamorphic sites (an addition only to an extensible object, a watched
one's left to the generic path, an addition kept as of its epoch, a
megamorphic entry matched by its key, an arguments object's indices
read through its mapping). One break at a time, restored byte for byte.
Prints which tests each break fails, then every one of those tests no
break failed.

    python -I tools/sabotage_j6.py <repository root>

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
S = 'src/string.rs'
H = 'src/shape.rs'
O = 'src/object.rs'
P = 'src/heap.rs'
I = 'src/interp/ic.rs'
# At most five cases a step, on the checks that guard correctness (the
# lead, 2026-11-25).
cases = [
    # J6.0: a window's units read from its offset in its buffer.
    (S, 'let from_at = usize::try_from(start - buf.origin).unwrap_or(0);',
     'let from_at = usize::try_from(*start).unwrap_or(0);'),
    # J6.0: Latin-1 widened into UTF-16, each unit.
    (S, '                    *d = u16::from(b);', '                    *d = u16::from(b) & 0x3f;'),
    # J6.0: a Latin-1 slice copied whole.
    (S, '                dst.copy_from_slice(bytes);\n            }\n            bytes.len()',
     '                dst.fill(0);\n            }\n            bytes.len()'),
    # J6a: a transition found by its key and attributes both.
    (H, '.find(|&&(k, f, _)| k == key && f == flags)', '.find(|&&(k, _, _)| k == key)'),
    # J6a: the last property lost, its spilled slot goes with it.
    (O, '                            self.spill.pop();\n', '                            self.spill.last();\n'),
    # J6a: a dead shape forgotten by its parent.
    (P, 'cell.retain_children(|child| kept(child as usize));', 'cell.retain_children(|_| true);'),
    # J6a: keys in the order they were added.
    (H, '        keys.reverse();\n', '\n'),
    # J6a: a slot past the inline ones.
    (O, 'Some(j) => self.spill.get(j).copied(),', 'Some(j) => self.spill.get(j + 1).copied(),'),
    # J6b: a watched object gaining a key bumps the epoch.
    (O, '        if self.watched\n            && !matches!(found,', '        if false\n            && !matches!(found,'),
    # J6b: a prototype's property read only through the prototype kept.
    (O, 'if cell.shape != shape || cell.proto != Value::reference(RefKind::Object, proto) {',
     'if cell.shape != shape {'),
    # J6b: an array's shapes are not an ordinary object's.
    (O, '        ObjectKind::Array => ARRAY_ROOT,\n', '        ObjectKind::Array => ROOT,\n'),
    # J6b: feedback naming what a collection freed is forgotten.
    (I, '                for ic in slots.iter_mut() {\n                    if gone(*ic) {\n',
     '                for ic in slots.iter_mut() {\n                    if false && gone(*ic) {\n'),
    # J6b: a watched object's prototype changed bumps the epoch.
    (O, '                if c.watched {\n                    shapes.bump();\n                }\n                c.proto = proto;',
     '                c.proto = proto;'),
    # J6b2: a property added only to an object still extensible.
    (O, '            || !cell.extensible\n            || cell.watched\n        {',
     '            || cell.watched\n        {'),
    # J6b2: a watched object's key added by the generic path, which bumps.
    (O, '            || !cell.extensible\n            || cell.watched\n        {',
     '            || !cell.extensible\n        {'),
    # J6b2: an addition kept only as of its epoch (a setter put since).
    (I, '            } if epoch == self.heap.shapes.epoch() => {\n                self.heap.cached_add(',
     '            } => {\n                self.heap.cached_add('),
    # J6b2: a megamorphic entry is its key's as well as its shape's.
    (I, '(e.shape == shape && e.key == key).then_some(e.ic)', '(e.shape == shape).then_some(e.ic)'),
    # J6b2: an arguments object's indices are not its vector's alone.
    (O, '                | ObjectKind::Arguments\n                | ObjectKind::Proxy', '                | ObjectKind::Proxy'),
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
FILTERS = ('string::tests::', 'shape::tests::', 'ic_tests::')
all_tests = set()
failed_ever = set()
r = subprocess.run(locked('silverjs sabotage j6 list', ['cargo', 'test', '-q', '--lib', '--', '--list']), cwd=root,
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
        r = subprocess.run(locked(f'silverjs sabotage j6 {n}', test, 900),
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
