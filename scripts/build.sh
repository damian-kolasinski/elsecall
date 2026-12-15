#!/bin/sh
set -eu
. scripts/lib/elsecall.sh
[ -n "${ELSECALL_ADMISSION:-}" ] || [ ! -x "$EC" ] || exec "$EC" run --label "elsecall build" -- "$0" "$@"
# The window too: install stores the elsecall-ui beside the executable, and keeps
# the previous window when there is none. Separate builds, as release packaging
# does, so the window's dependencies never change how the service compiles.
cargo build --locked --release
exec cargo build --locked --release -p elsecall-ui
