#!/bin/sh
# Run the tests nextest's arguments choose, on the fleet's Mac that can finish
# them first: `mise run test -p elsecall-fleet`, or `mise run test -E 'test(/^placement::/)'`.
# A focused run takes seconds; pinned here, it waits minutes behind heavy work
# while other Macs are idle.
set -eu
. scripts/lib/elsecall.sh
[ $# -gt 0 ] || { echo "test: choose tests, as in 'mise run test -p elsecall-fleet'; 'mise run check' runs them all" >&2; exit 2; }
[ -n "${ELSECALL_ADMISSION:-}" ] || [ ! -x "$EC" ] || {
  # Blessed goldens must land in this checkout, and timings belong to a known Mac.
  where=--placeable
  [ -z "${ELSECALL_UI_BLESS+set}${EC_TEST_PERF+set}" ] || where=--pinned
  # Another member sees none of the caller's variables: carry the ones tests read.
  set -- "$0" "$@"
  [ -z "${ELSECALL_UI_SKIP_GOLDENS+set}" ] || set -- "ELSECALL_UI_SKIP_GOLDENS=$ELSECALL_UI_SKIP_GOLDENS" "$@"
  [ -z "${NEXTEST_TEST_THREADS+set}" ] || set -- "NEXTEST_TEST_THREADS=$NEXTEST_TEST_THREADS" "$@"
  exec "$EC" run "$where" --hold-limit "${ELSECALL_HOLD_LIMIT:-10m}" --label "elsecall test" -- env "$@"
}
# Cargo alone would look only in the root package, and a filter that names
# another crate's tests would pass without running them.
packages=--workspace
for argument; do
  case $argument in -p* | --package | --package=* | --workspace | --all) packages= ;; esac
done
set -- python3 scripts/test-environment.py cargo nextest run --locked ${packages:+"$packages"} "$@"
# `mise run` put the tools on PATH here. A placed run starts from the member's
# service instead, whose PATH can lack even mise.
[ -n "${MISE_TASK_NAME:-}" ] || {
  PATH="$HOME/.local/bin:/opt/homebrew/bin:$PATH"
  export PATH
  set -- mise exec -- "$@"
}
exec "$@"
