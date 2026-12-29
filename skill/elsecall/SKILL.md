---
name: elsecall
description: Run builds, tests and other heavy commands through Elsecall, which admits work when this Mac has room and can place it on another Mac in the fleet, and adopt it in a repository's scripts. Use for fleet disk usage, storage scans and schedules, when a repository's scripts call `elsecall` or source an Elsecall guard, when asked to run work on another fleet member, or when integrating a project with Elsecall.
---

# Elsecall

Elsecall admits heavy work onto this Mac only when it has room, and can place it on another Mac in the same fleet. Run builds, tests and other heavy commands through it when a repository's scripts already do, or when the operator asks.

## Rules

- Every command except `run` and `skill show` prints one JSON document on stdout, failures included. Exit 0 is success, 1 a failed operation, 2 an invalid command. Branch on `error.code`, never on message text, and follow `error.hint`.
- `elsecall run [options] -- COMMAND...` passes the command's output, signals and exit code through. Exit 125 is Elsecall's own failure: the stderr line before the JSON envelope says what happened and what to do. Pass that line on unchanged.
- Never retry a `fleet_busy` or `service_unavailable` failure in a loop. Wait as the failure line says, then run the same command once more.
- A script that re-executes itself through `elsecall run` (its entry line) is admitted as a whole. Call it by its path, as `Scripts/build.sh`, not through `elsecall run` and not as `sh Scripts/build.sh`.
- `ELSECALL_ADMISSION` in a command's environment says how it was admitted. Never set it yourself.
- On the master, `elsecall run --member NAME -- COMMAND...` runs on that member: from a git working tree in the member's copy of the tree, from outside one in the member's home directory with nothing synced, as for `elsecall run --member macbook-pro -- sw_vers`. On any other member, or from inside other Elsecall work, it runs here instead; `ELSECALL_MEMBER` in the command and `elsecall explain RUN_ID` say where it ran.
- `elsecall fleet` lists what needs attention in `data.attention`. Each item's `actions` give an `elsecall` command as its arguments and the member to run it on (`run_on`); leave an action with `person_only: true` to the operator unless they ask you to start it. An item without actions needs a person outside Elsecall: pass its `hint` on to the operator.
- A member that is `unreachable` after a restart may be waiting for its FileVault password. `elsecall fleet unlock <member> --user <account>` gives it that from another Mac on its network, with the password on standard input. The password is the operator's: never ask for it in chat; run the command only when they give you a way to pipe it in.
- `elsecall runs` shows what is running and queued here; `elsecall explain RUN_ID` shows why a request waited, ran where it did, or failed.
- `ELSECALL=off` runs everything directly, without admission. Use it only when the operator asks, or to test a script without the service.
- Install, update or uninstall Elsecall only when the operator asks: other projects on this machine depend on its installation.

## Storage

Read `elsecall fleet` for each reachable member's `status.copies.disk` (total and available bytes, pressure threshold) and `status.copies.storage` (scan time, schedule and ranked categories). Use `elsecall storage` for the local report. To refresh, run `elsecall storage scan` once. It returns immediately. Check `running`, `failed` and `scanned_at` with `elsecall storage` before using the results. On the master, from outside a checkout, use `elsecall run --member macbook-pro -- elsecall storage scan` for that member. Verify the destination first. The default is 03:00 local daily. Only change it on request, for example `elsecall storage schedule --hour 2 --every-hours 6`. Shared blocks can inflate estimates. Never treat them as reclaimable space or delete data based on a scan.

### Stale worktrees

`elsecall worktrees scan` looks, on this Mac only, for git worktrees nobody needs any more. It returns immediately; poll `elsecall worktrees --summary` until `running` is false, then check `error`, `scanned_at` and `report.tools`: a tool the operator uses must not be `not_installed`. `elsecall worktrees --outcome stale` lists those nobody owns whose deletion would lose nothing. `needs_decision` holds unsaved work named in `reasons`, and `kept` is in use or a check could not tell. It is a report of one moment, not permission: Elsecall deletes nothing, and you never delete a worktree because of it unless the operator asks; check that worktree again right before you do. An entry in `unanswered_sessions` with `open` true may be at work in any worktree, so take it as a doubt about all of them, `stale` or not. The report names private folders and branches; don't copy it into public text.

## Topics

`elsecall skill show NAME` prints a topic (in an exported copy of this skill, `references/NAME.md`):

- `integrate`: adopt Elsecall in a repository's scripts (the guard, entry lines, per-command prefixes, leases), failure lines, environment controls, precedence, run IDs, and outputs a placed run brings back.
