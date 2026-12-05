# Run inside an admitted, full-capacity member run. The owner password is
# supplied on stdin and only shell builtins handle it before Apple's tools.
set +x
set +a
unset password
set -eu
PATH=/usr/bin:/bin:/usr/sbin:/sbin
export PATH
test "$ELSECALL_MEMBER" = "$1" && test "$ELSECALL_ADMISSION" = granted || exit 70
/usr/bin/pmset -g batt | /usr/bin/head -1 | /usr/bin/grep -Fq "'AC Power'" || exit 71
ec="$HOME/Library/Application Support/Elsecall/elsecall"
"$ec" runs --limit 1 | /usr/bin/jq -e --argjson size "$3" '.data.member | .capacity.capacity == $size and .in_use == $size' >/dev/null || exit 72
# Confirm the current local roster still authorizes the caller as master.
"$ec" fleet | /usr/bin/jq -e --arg epoch "$4" --arg master "$5" --arg key "$6" '
    .data | .epoch == ($epoch|tonumber) and .master == $master and
    any(.members[]; .this_member and .key == $key and .in_sync and .readiness == "ready")
' >/dev/null || exit 72
/usr/bin/curl --disable --noproxy '*' --unix-socket "$HOME/Library/Application Support/Elsecall/service.sock" \
    -fsS --max-time 10 -X POST "http://localhost/v1/runs/$ELSECALL_RUN_ID/reboot-hold" >/dev/null || exit 72
owner=$(/usr/bin/id -un)
uid=$(/usr/bin/id -u)
IFS= read -r password || exit 73
# Validate in this shell's sudo session. Never provide the password as an argument.
printf '%s\n' "$password" | /usr/bin/sudo -S -p '' -v >/dev/null 2>&1 || exit 73
set -- /usr/sbin/softwareupdate --install "$2" --restart --user "$owner" --stdinpass --agree-to-license
if /bin/launchctl print "gui/$uid" >/dev/null 2>&1; then
    set -- /bin/launchctl asuser "$uid" "$@"
fi
printf '%s\n' "$password" | /usr/bin/sudo -n -- "$@" >/dev/null 2>&1 || exit 74
unset password
# Keep the grant through the shutdown countdown. The controller verifies the
# next boot even if the updater exits successfully but the restart is delayed.
exec /bin/sleep 300
