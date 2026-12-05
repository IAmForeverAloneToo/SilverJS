#!/bin/bash
# Fetches Test262 at the revision the runner pins (src/bin/test262.rs's
# REVISION) into <dir>, its files exactly upstream's bytes: no line end
# conversion, whatever the system's git asks for (core.autocrlf), set
# before anything is checked out, so the line-terminator tests read their
# own bytes. The runner refuses a checkout whose harness has a CR.
#   bash tools/fetch_test262.sh <dir>        (from the repository root)
set -eu
dir=${1:?usage: fetch_test262.sh <dir>}
rev=$(grep -o 'const REVISION: &str = "[0-9a-f]*"' src/bin/test262.rs | grep -o '[0-9a-f]\{40\}')
[ -n "$rev" ] || { echo "fetch_test262: no REVISION in src/bin/test262.rs" >&2; exit 1; }
git -c core.autocrlf=false clone --quiet --no-checkout https://github.com/tc39/test262.git "$dir"
git -C "$dir" config core.autocrlf false
mkdir -p "$dir/.git/info"
printf '%s\n' '# Upstream bytes: no line end conversion.' '* -text' > "$dir/.git/info/attributes"
git -C "$dir" -c core.autocrlf=false checkout --quiet "$rev"
echo "fetch_test262: $dir at $rev"
