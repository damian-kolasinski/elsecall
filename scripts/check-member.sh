#!/bin/sh
# Entry on the requested member. A disabled or unmanaged run, or a call
# from a non-master, can stay on the caller. Don't check the wrong tree.
set -eu
if [ "${ELSECALL_ADMISSION:-}" != granted ] || [ "${ELSECALL_MEMBER:-}" != "$1" ]; then
  echo "check: the requested member did not receive the run. Run from the fleet master." >&2
  exit 1
fi
if [ -n "$2" ] && [ "$(git merge-base HEAD mergegate/main)" != "$2" ]; then
  echo "check: the member needs the same review base. Track mergegate/main or include it in workspace refs." >&2
  exit 1
fi
shift 2
# The service's PATH can lack mise and the repository's Cargo wrapper.
# The task inherits the grant, so its usual entry guard runs the body once.
export PATH="$HOME/.local/bin:/opt/homebrew/bin:$PATH"
# The service may see only Apple's Python. A --tool selection lasts one
# invocation. Keep the same installed Python when an affected check starts
# the full gate through a second invocation of mise.
if ! python3 -c 'import tomllib' 2>/dev/null && python_root=$(mise where python@3 2>/dev/null); then
  export MISE_PYTHON_VERSION="${python_root##*/}"
fi
exec mise run "$@"
