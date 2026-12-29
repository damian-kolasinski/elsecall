#!/bin/sh
set -eu
. scripts/lib/elsecall.sh
if [ "$#" -gt 0 ]; then
  exec python3 scripts/place_check.py "$EC" check "$@"
fi
# Check the session running the UI suite. A local launch can fail before
# queueing. Check again on entry after a wait or dispatch to another Mac.
if [ -f crates/elsecall-ui/Cargo.toml ]; then
  python3 scripts/check_metal.py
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
