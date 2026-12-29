#!/bin/sh
set -eu
. scripts/lib/elsecall.sh
if [ "$#" -gt 0 ]; then
  if [ "$#" -ne 2 ] || [ "$1" != --member ] || [ -z "$2" ] || [ "${2#-}" != "$2" ]; then
    echo "usage: mise run check [-- --member NAME]" >&2
    exit 2
  fi
  if [ ! -x "$EC" ] || [ -n "${ELSECALL_ADMISSION:-}" ]; then
    echo "check: choose a member from the master with Elsecall installed, outside an existing run" >&2
    exit 1
  fi
  # A copy carries the branch's upstream but may lack other remote refs.
  # Never silently drop the module-shape comparison with the review base.
  git rev-parse --show-toplevel >/dev/null
  base=
  if git rev-parse --quiet --verify mergegate/main >/dev/null; then
    base=$(git merge-base HEAD mergegate/main)
  fi
  exec "$EC" run --label "elsecall check" --member="$2" -- \
    /bin/sh scripts/check-member.sh "$2" "$base"
fi
[ -n "${ELSECALL_ADMISSION:-}" ] || [ ! -x "$EC" ] || exec "$EC" run --label "elsecall check" -- "$0" "$@"
cargo nextest --version >/dev/null 2>&1 || {
  echo "check: cargo-nextest is missing; run 'mise install'" >&2
  exit 1
}
cargo fmt --all -- --check
python3 scripts/module_shape.py
python3 scripts/crate_graph.py
cargo clippy --workspace --locked --all-targets -- -D warnings
scripts/check-local-channel.sh
if [ -d scripts/vm ]; then
  python3 -m unittest discover -s scripts/vm -p 'test_*.py'
fi
if [ -d distribution ]; then
  python3 -m unittest discover -s distribution -p 'test_*.py'
fi
if [ -f scripts/test_check_selection.py ]; then
  python3 -m unittest discover -s scripts -p 'test_*.py'
fi
# nextest does not run doctests. Both run even if the first fails.
status=0
python3 scripts/test-environment.py cargo nextest run --workspace --locked || status=$?
python3 scripts/test-environment.py cargo test --doc --workspace --locked || status=$?
exit "$status"
