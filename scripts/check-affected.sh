#!/bin/sh
set -eu
. scripts/lib/elsecall.sh
# A plan reads source files but starts no builds. Learn its cost separately.
label="elsecall check affected"
for argument do
  case "$argument" in
    --member|--member=*) exec python3 scripts/place_check.py "$EC" check:affected "$@" ;;
    --dry-run) label="elsecall check plan" ;;
  esac
done
[ -n "${ELSECALL_ADMISSION:-}" ] || [ ! -x "$EC" ] || exec "$EC" run --label "$label" -- "$0" "$@"
exec python3 scripts/check_affected.py "$@"
