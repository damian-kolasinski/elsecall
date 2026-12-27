# Unlocking a member after a restart

A Mac with FileVault on starts, after a power cut or an update, only as far as its
unlock screen. Until someone enters a password there, its data volume stays locked and
none of its services run: no Tailscale, no Elsecall. From macOS 26, on Apple silicon and
with Remote Login on, the Mac already answers SSH at that point, and a password it
accepts unlocks the volume (`man apple_ssh_and_filevault`). `elsecall fleet unlock` does
that from another member on the same local network:

```sh
printf '%s\n' "$PASSWORD" | elsecall fleet unlock mac-mini --user me
```

`--user` is an account that may unlock FileVault on that Mac. The password arrives on
standard input, for example from a password manager's command-line tool, and is never an
argument, stored or logged. It is a person's to give: an agent runs the command only when
handed a way to pipe the password in.

## What it does

1. Asks the local service for the member. One that answers already is left alone
   (`outcome: already_reachable`).
2. Looks for it where this member last reached it: its local network addresses, then its
   Bonjour name. `--host` replaces both when its address changed.
3. Offers the password over SSH, once. After the member got it, no other address is tried
   and nothing is repeated, since wrong passwords add up until macOS refuses the account
   for a while: `ssh_password_refused`, or `account_temporarily_locked`. On macOS 26 the
   third wrong password in a row did that, for the right one too, for about a minute. A
   locked Mac refuses a wrong password in the same words as a running one, so
   `ssh_password_refused` does not say which it is.
4. Waits up to `--wait` (default 5 minutes) until the member answers over the tailnet, and
   prints `outcome: unlocked` and the `host` it was found at. Progress goes to standard
   error.

A Mac that turns out not to be locked gets up to a minute to answer, and otherwise fails
with `member_not_locked`: Tailscale or Elsecall is not running there. One that takes no
passwords over SSH fails with `member_takes_no_password`; a locked Mac always does. One
that hangs up after the password without a word and does not come back fails with
`member_unlock_unconfirmed`. One that unlocked
but did not come back fails with `member_unlocked_not_back`: a service in the desktop
session starts only when someone signs in at the desktop. A background-session service that starts at boot, as Add Mac installs it, comes back
by itself.

## What it needs beforehand

- **Remote Login on the member**, turned on while it was running.
- **A network it joins by itself.** Ethernet is the reliable choice. Early macOS 26
  releases are reported not to join Wi-Fi before the unlock.
- **A member that reached it before.** Each member asks the others every 30 minutes, and
  whenever something reads `elsecall fleet`, and keeps what they said in
  `members-last-reached.json`; an unreachable member shows it as `last_reached`. Without
  it the command fails with `member_never_reached`, or `member_host_key_unknown` when the
  member had no SSH host keys or ran an older build.

## Security

- **The password goes only to the member itself.** Members report their public SSH host
  keys over the authenticated member channel, and OpenSSH must see one of them before it
  offers the password; there is no trust on first use and no way to skip the check. macOS
  keeps a copy of the same keys on the volume it starts from, so they hold before the
  unlock too: on two Macs with macOS 27, all three public keys there were identical to
  those in `/etc/ssh`. Another machine at the old address is passed over
  (`host_key_changed`), and nothing it says counts.
- **The first host keys a member reports stay**, under its name, whatever it or a changed
  roster says later. A member's service runs as its account, so someone who took that
  account over could otherwise report a key of their own and be sent the password. A Mac
  that is already theirs when it first reports host keys is not caught.
- **Only the operator replaces them**, on each Mac that should unlock the member:
  `elsecall fleet forget-host-keys <member>`, after installing macOS anew there. While a
  member reports only other keys than the ones on record, `elsecall fleet` shows
  `last_reached.reports_other_host_keys: true` for it. If nothing explains that, treat
  that Mac's account as taken over.
- **The operator's SSH configuration, agent and keys are not used**, as in
  [Add Mac](add-mac.md).
- **The command runs in its own process**, since macOS lets that, unlike the service, reach
  the local network. The service never sees the password.
- **Nothing is changed on the member.** Whether a locked Mac should answer SSH at all is
  the operator's choice: turning Remote Login off ends it.
