# Elsecall reference

For installation and a first run, start with the [README](../README.md).

## Desktop UI

`elsecall-ui` is a native window that lists the fleet the local service already
reports. Releases ship the matching window alongside the CLI. In a desktop session,
`elsecall install` puts it in place as `~/Applications/Elsecall.app`, so it opens from
Finder, Spotlight or Launchpad; `elsecall install --open` also opens it, and
`elsecall ui` opens it later. After installing a newer release and running
`elsecall install`, an already open window offers **Upgrade and reopen**. Clicking it
replaces the app and opens the new window; a failed upgrade keeps the old window open
with a retryable error. See [crates/elsecall-ui/README.md](../crates/elsecall-ui/README.md).

`install` reports what it did with the window as `data.window.state`:

| State | Meaning |
| --- | --- |
| `opened` | The app is in place and its window reported that it is ready (`--open`) |
| `placed` | The app is in place at `app`; open it from Finder or with `elsecall ui` |
| `background_session` | The service runs without a desktop login, so no app is placed |
| `not_included` | The installed build has no window, such as a source build of the CLI alone |
| `failed` | The service is installed, but the app could not be placed or opened (`error`) |

A window problem never fails the installation itself. With `--open`, `install` exits 1
unless the state is `opened`, still printing the whole result. A window that is
already open stays open beside the new one and offers **Upgrade and reopen**.

## Install a release

On an Apple silicon Mac, one command installs the latest release and opens its window:

```sh
curl -fsSL https://github.com/damian-kolasinski/elsecall/releases/latest/download/install.sh | sh
```

The [installer](../distribution/install.sh) installs mise from <https://mise.run> when it is
missing, selects the release in mise's global configuration (`mise use --global --pin`),
and runs that release's `elsecall install --open`. mise's packslip backend checks the
release's signature against its GitHub repository before anything from it runs. The
installer attached to a release installs exactly that release, so `latest/download`
installs the latest release even while mise's own `latest` has not caught up with it;
`ELSECALL_VERSION=0.2.0` chooses another. In an account without a desktop session the service is installed and the
window is skipped. Once Tailscale is running, this machine is the master of a fleet of
one; see "Fleet" to add others. The installer is attached to every release and changes no shell configuration;
it says how to put `~/.local/bin` on `PATH` when it is missing.

The same steps by hand: a version tag publishes a signed archive. mise installs it through packslip, which
checks the signature before putting `elsecall` on `PATH`. `elsecall install` copies
the service executable and its matching desktop window into this account's installation
and puts the window in place as an app. `--open` opens it; afterwards, open it from
Finder or with `elsecall ui`, or use **Upgrade and reopen** in an already open window
after updating.

```sh
mise use -g packslip:github.com/damian-kolasinski/elsecall@0.1.0
mise exec -- elsecall install --open
elsecall status
```

`mise exec` runs the release just selected even when the shell does not activate mise.

Replace `0.1.0` with the release you want. On a fleet, do this on the master, then
run `elsecall fleet upgrade` there. See "Upgrading the fleet".

## Update a release

After installing a version with the updater, the service checks for newer stable
releases at startup and hourly. A fresh cached check survives a service restart.
An open window shows the available version beside **Upgrade and reopen**. Clicking
it downloads and installs the matching CLI, service and UI, then reopens the window.
Background checks never install anything. Network failures preserve cached offers
and do not interrupt the fleet view.

A check reads GitHub's latest-release page and confirms that the release's archive
and signature are published, using GitHub's web pages rather than its REST API: the
API allows only 60 unauthenticated requests an hour per address, which every Mac
behind one router shares. A check that cannot reach GitHub reports
`release_check_failed` as `check_error` in `elsecall update status`; the service tries
again within the hour.

The same updater is available to scripts through the local service:

```sh
elsecall update check
elsecall update install
elsecall update install --reopen
elsecall update status
```

Checking never installs anything. Installation verifies the CLI and its companion
window through mise's packslip backend, waits up to five minutes for the work a
restart would cut short to finish, then restarts the service. That is runs placed
between this machine and other members, a placement on its way to a member,
Elsecall's own running pass, and a request queued by an `elsecall` too old to ask
the new service again. Local runs and leases keep running through the restart, and
the CLI's queued requests wait for the new service and ask it again (see
"Admission and leases"), so neither holds an update back. Leftover processes of
placed runs are stopped by the restart, earlier than their cap would have. While
the update waits, no new placement offer leaves this machine once admission
closes for the install. `--wait 15m` changes the wait (up to one hour). Work is
never killed to make room for an update; if such work outlasts the wait, the update
returns `update_deferred`. `--no-wait` returns a durable job immediately.

The helper survives the restart and records download, waiting, install, selection,
reopen and rollback progress in `update status`. It restores the previous CLI,
service and staged window on failure. `--reopen` also opens the matching native
window and requires its readiness acknowledgment. A failed rollback preserves the
backup and reports recovery guidance. An interrupted helper reports an error;
`doctor` and the preserved update state remain available for recovery. If the
helper is killed while the service is unloaded, run the preserved
`"$HOME/Library/Application Support/Elsecall/release-update/previous/elsecall" install` manually to
restore the service, then run `elsecall doctor`.

**On a master, an update covers the fleet.** Once an update has installed a release
on the master of a fleet with other members, the master's restarted service gives
them the same build within a second of the update finishing, exactly as
`elsecall fleet upgrade` does (see "Upgrading the fleet"): each member waits for its
own work up to the update's allowed wait (`--wait`), then installs, confirms and rolls
back on failure. It runs once per update and starts again
if a restart cuts it short. `elsecall update status` reports it as `fleet`
(`distributing`, then `distributed` with each member's `outcome`, or `failed`), and the
window says "Updating the fleet to …" meanwhile. The `job` is the master's own
update, so it says `succeeded` once the master runs the release, whatever its
members did; `fleet.outcome.complete` says whether every member runs it too. A
member it leaves behind, such as a busy or unreachable one, keeps its build and is
marked in the window until the next update or `elsecall fleet upgrade` reaches it;
nothing undoes the master's own update. Each member in `fleet.outcome.members` has
its `outcome`, the `error` that `elsecall fleet upgrade` reports for it (such as
`desktop_unavailable`, whose `hint` has the commands that move it), and a
`next_step` when it still needs one: the retry for a `deferred` member, or a boot
starter for one the upgrade moved to the background session.

The updater requires mise with packslip support. It changes only an existing
Elsecall request in the user's global mise configuration and preserves other
tools and project pins. That global request becomes the exact installed version,
including when it previously tracked `latest` or a version range. Verified trees
referenced by mise remain cached; unreferenced attempts are removed. Local development builds are compared by their package version,
so a published release with the same version is not offered as an upgrade.


## Storage

Fleet reads capacity from the volume holding each member’s workspace root on
every refresh. In `status.copies.disk`, subtract `available_bytes` from
`total_bytes` for used space. Older members can omit the total. The amber
warning uses the existing housekeeping pressure threshold.

- `elsecall storage` shows this Mac’s schedule and latest results, also in
  `status.copies.storage` on the fleet. Only category totals leave the member.
- `elsecall storage scan` requests an admitted local scan and returns immediately.
  Repeat requests share an outstanding scan. Check `running` (includes queued
  work), `failed` and `scanned_at` for completion. The previous report stays
  visible during a scan or after a failure.
- `elsecall storage schedule --hour 2 --every-hours 6` scans at 02:00, 08:00,
  14:00 and 20:00 local time. Each Mac defaults to 03:00 daily. Use
  `elsecall storage schedule` to restore defaults. Intervals can be 1, 2, 3,
  4, 6, 8, 12 or 24 hours. Changes take effect without restarting. Scheduled
  scans are deferrable, skip after 30 minutes waiting for admission, and
  coalesce missed intervals on wake. These commands never remove files.

The service measures T3 and Codex worktrees, Developer, tool and app caches,
Xcode and simulators on the workspace volume. Standard Mac homes also include
Applications and system simulator data. Workspace copies use the latest
housekeeping measurements. Categories may overlap. APFS clones and hard links
can count multiple times, so estimates can exceed capacity. Inaccessible or
changing trees can yield partial readings. The private service directory holds
`storage-schedule.json` and `storage-history.json`. The latter keeps the most
recent observation on each of eight local calendar days. A seven-day delta
needs complete readings at both ends. Growth frequency compares only adjacent
days with complete readings.

## Worktree report

`elsecall worktrees` reports which git worktrees on this Mac nobody needs any more. It
only reports. Nothing here deletes, moves, prunes or changes a worktree, and there
is no option to.

- `elsecall worktrees scan` requests an admitted local scan and returns
  immediately. Repeat requests share an outstanding scan. Run it from a shell that
  has the account's usual `PATH`, `T3CODE_HOME`, `CODEX_HOME` and `CLAUDE_CONFIG_DIR`:
  tools and sessions are looked for there as well as in their usual places. A tool
  whose variable names a folder that is not there counts as not answering, with the
  cause `unreadable`. So does one whose `t3` or `claude` this `PATH` finds inside one of
  the checkouts looked at, which is not run, with the cause `program_in_checkout`.
- `elsecall worktrees` shows the latest report. `--outcome stale`,
  `needs-decision` or `kept` lists only those worktrees. `--summary` has counts in
  place of the lists: `outcomes`, `reasons`, and in `apart` how many entries each
  list of what was not judged has. It keeps `tools` and `unanswered_sessions` in full.
  `running` includes queued work, and `scanned_at`
  says when the report was made. `error` says why the last scan ended without a
  report, or that the report could not be saved; a restart does not clear it. The
  report before it stays.
- `elsecall worktrees keep PATH` always keeps a worktree, or every worktree in a
  folder, from the next answer on. `keep` without a path lists them. `unkeep PATH`
  takes a path off the list; scan again to see what else needs its worktrees.

The report names folders, branches and repositories, so it stays on this Mac: it
is not part of `elsecall fleet` or the log.

Each worktree has one outcome:

| Outcome | Meaning |
| --- | --- |
| `stale` | Every check was made; nobody owns the worktree and deleting it would lose nothing. |
| `needs_decision` | Nobody owns it, but deleting it would lose what its `reasons` name. |
| `kept` | Something needs it, or a check could not tell. |

`stale` describes the moment of the scan, whose evidence is minutes old by its end.
**Anything that deletes a worktree must check that one worktree again immediately
before acting.**

A worktree is `kept` for these reasons:

| Code | Meaning |
| --- | --- |
| `keep_listed`, `locked` | You put it on the keep list, or `git worktree lock` holds it. |
| `contains_checkout` | Another checkout is inside it. |
| `used_by_copy` | Another folder uses its git directory, as a copy made with `cp -R` does. |
| `open_session` | A T3 Code, Codex or Claude Code session is open in it. |
| `process_using` | A process works in it, was started in it, has a file in it open, runs a program from it, or names it on its command line. |
| `elsecall_run_active` | An Elsecall run, lease or queued request came from it or one of its submodules. |
| `objects_borrowed` | Another repository reads its git objects. |
| `submodule_worktree` | A submodule's repository, which goes with it, has a worktree of its own. |
| `linked_from` | A link or a launch agent leads into it. |
| `recent_activity` | A file, `HEAD`, an Elsecall run or a session changed within the last 7 days, whatever became of the session since. |
| `cannot_tell` | `check` failed, timed out or was not made, for the reason in `cause`; `path` names the place it is about, if it is not the worktree. |

It needs a decision when nothing keeps it and deleting it would lose one of these:

| Code | What would be lost |
| --- | --- |
| `uncommitted_changes`, `untracked_files` | Work that was never committed, also files left where a submodule is not checked out. |
| `unrecorded_content` | Tracked files with other content than git recorded, though `git status` calls them unchanged. A filter (`filter=` in the attributes) left something out when they were added, such as a notebook's output or a secret, or put a Git LFS pointer in its place. `examples` names the first ones. |
| `nested_repository` | A git repository, or a worktree of one, in a folder with tracked files, where git does not mention it. `path` names its `.git`. |
| `operation_in_progress` | A rebase, merge, cherry-pick, revert or bisection that has not ended, or an `index_locked`. |
| `ignored_files` | Ignored files that are neither recognised as rebuildable nor the same in the main checkout. `examples` names the first in each ignored folder. |
| `unpushed_commits` | Commits on no remote and not merged. With `held_by_local_branch`, a local branch still has them after the worktree is gone. |
| `left_behind_commits` | Commits that only the worktree's own reflog of `HEAD`, or its `ORIG_HEAD`, leads to, as after a `git reset` or a detached `HEAD` that moved on. |
| `private_refs` | Such commits that only a ref of this worktree leads to, as during a bisection. |
| `tagged_commits` | A submodule's commits that only a tag leads to, which the main checkout's submodule does not have. The tag can be the remote's own: git does not say where one came from. |
| `submodule_stash` | A stash in a submodule. The repository's own stashes outlive its worktrees. |

A loss inside a submodule names it in `submodule`. A submodule's commits, branches,
tags and reflog are in the worktree's own git directory and go with it. A submodule that
keeps no reflog (`no_reflog`) can have commits nothing names any more, so it cannot be
told. The worktree's own commits are in the shared repository: with reflogs turned off
only `ORIG_HEAD` leads to those it left behind. Nothing leads to earlier ones already, and
deleting it changes nothing for them.

git says nothing about what it does not look at, so its word that a worktree is clean is
not enough. Everything on disk has to be explained: it is in the index of the worktree or
of a submodule, git names it as untracked or ignored, or it is in a folder recognised as
below. Empty folders, sockets and pipes have nothing to lose. Anything else keeps the
worktree with the check `working_tree` or `submodules` and its `path`: the cause
`unknown_to_git` for a file in a `.git` that is no repository, or one whose name git
takes for another's, and `other_volume` for a place where another volume is mounted.
A tracked file whose name is only spelled in another way on disk, with other letter case
or accents composed differently, is the same file.

git also takes a file with the size and times in its index for unchanged. So it is made to
read every tracked file again, without the filters the repository names, which are never
run. A file that then differs is `unrecorded_content`, unless the main checkout has the
same. A Git LFS file is clear while its undamaged object is in `lfs/objects` of the
repository, or for a submodule in that of the main checkout's submodule. If it is not
there, the report cannot tell whether a remote has it. Differences git makes itself, in
the line ends of text, its encoding (`working-tree-encoding`) and `$Id$` (`ident`), are
none. Attributes can call a file text that is none, such as `* text eol=lf` an image. git
then takes bytes out of it when it is added, so such a file is compared as it is.

git's configuration can name programs to run, hooks and filters among them, or have git
pass over a difference. For the report's questions such settings do not count.

Ignored folders are recognised by names only tools use, such as `node_modules` or
`.build`; by common names such as `build` with a matching project file beside them; or
by a mark in them (`CACHEDIR.TAG`), as Cargo's `target` has. None may hold a git
repository, bare or not, except the package checkouts of SwiftPM and Mix and the bare
repositories SwiftPM makes them from. Those with a common name or only a mark may hold no
signing file, database or `.env` file either.

Commits count as merged when the same change, to the last space, is in a remote's
default branch, or when merging them there changes nothing, or changed nothing at one of
the first 40 commits there that touched the same files afterwards. That finds squash
merges. Commits whose changes cancel each other out show nothing that way, so they do
not count as merged. When no branch or tag has the commits, each one must be found: by
its own change, or because the squashed commit covers every file it touched.
`commits_outside_remotes` counts the commits no remote has even when they are merged.

Trial merges write to a private folder. In the repository git only renews the time of an
object file it has already.

The scan reads remote-tracking refs as they are and never fetches, so a commit counts
as pushed until the next fetch or prune, even if its branch was deleted on the remote
since. History is read as it is: replacement refs and grafts do not count.

`cannot_tell` with the check `folder` means that the folder is not the worktree git
lists there, for example because it was replaced by a separate clone. With the cause
`other_working_tree`, git's settings (`core.worktree`) send it to the files of another
folder. A submodule's can do so after its worktree was moved by hand.
`not_checked` lists checks left out because something cheaper to find already keeps
the worktree. git can keep refs and their history in another format than files
(`extensions.refStorage`); this does not read it, so such a repository's worktrees are
kept with the cause `unsupported_ref_storage`. A repository or folder that cannot be read may hold something that
depends on any worktree, so it keeps them all and `path` names it.
`allocated_bytes_may_be_shared` counts blocks that clones can share, so deleting may
free much less.

`unanswered_sessions` lists sessions that a tool names but does not show, so nobody
can say where they work. Only the worktrees of the session's own project are kept
because of one. **An open one (`open` is true) can be at work in any worktree on this
Mac**, so whoever deletes worktrees by this report, a person or a program, must take
it as a doubt about every one of them, `stale` or not.

Main checkouts are never judged. What could not be judged is listed apart:

- `missing`: entries git still has for folders that are gone.
- `leftover_folders`: folders among the tools' worktrees that are no checkout and
  hold no worktree. Nothing looks into them, so they may hold work.
- `unresolved_folders`: folders that name a repository which is not there, as when
  its volume is not mounted (`repository_missing`), or which does not list them
  (`not_registered`), and worktrees that lost their `.git` file
  (`git_file_missing`). They may hold work.
- `unread_repositories` and `unread_folders`: what could not be read. Worktrees in
  them may be missing from the report.

Repositories are looked for under `~/Developer`, `~/.t3/worktrees` and
`~/.codex/worktrees`; git then names their worktrees wherever those are. Paths are
compared by the place they lead to, so links, letter case and the data volume's
prefix make no difference.

The tools are asked as follows. One that is not installed owns nothing. One that is
there, or that left data or worktrees behind, but does not answer keeps every
worktree. `tools` says how each was treated:
`asked`, `not_installed`, or `did_not_answer` with its `cause`. If one you use says
`not_installed`, scan again from a shell whose `PATH` has it.

- T3 Code, through `t3 thread list` and `t3 thread show`: a thread is open until it is
  settled, and also after that while it runs or waits on something. So is a subagent
  that an open thread waits on; one without a thread of its own counts for every
  worktree of the project. T3 Code settles threads by itself too, once their work is
  merged or after some idle days, so settled does not mean that a person looked, and it
  never shortens the 7 days. A settled thread counts as activity at its `settledAt`: when
  a person settled it, or when it was last active if T3 Code did. The list comes in
  pages that shift while threads are used, so it is asked for again until it has
  nothing new. A thread counts for every worktree of its task: for a
  project of several repositories, T3 Code makes one of each in a folder it names
  `<branch>-<16 hex digits>`. Where that folder cannot be made out, the project's other
  worktrees cannot be told. A thread that T3 Code cannot show counts for every worktree
  of its project. One of T3 Code's own worktrees whose repository has no project any
  more cannot be told.
- Codex, from its thread index: a thread is open while a Codex process has it
  loaded, or while it is pinned. Other threads, also archived ones, count as activity. If
  an update left more than one index, the threads of each count, so an old one can keep
  worktrees too: those of a thread pinned in it, or all of them if it cannot be read.
- Claude Code, through `claude agents --json`: a session is open while it is listed.
  Others count as activity. `claude` is the one the shell's `PATH` finds, or else
  `~/.local/bin/claude`.

Conversations are never read. Links are looked for in every checkout found, in the
folders those are looked for in, directly in the home folder, and in its usual
places for tools and agents' skills.

Some things stay out of sight. T3 Code does not list archived threads or side chats. A
side chat works in the worktree of the thread it was started from, also after that one is
settled, so only its activity of the last 7 days keeps the worktree. T3 Code does not
list a subagent's thread that nobody waits on either, or name a project in a subfolder
of a repository whose main checkout has a project too; a Codex session can keep no
index entry; a Codex or Claude Code session, or a process, started in a folder around
several worktrees says nothing about them unless it names one; an editor that has a
worktree open is not seen while no process works in it or names it; and links, or copies
of a worktree, can be in other places. So can files another account's processes have open, a run or lease requested
from outside a checkout, and a lease taken before this report existed, because leases
did not record their checkout then.

The private service directory holds the report and the keep list in `worktrees/`.

## Build and install

Requires macOS, Xcode command-line tools, and Rust 1.99.0. A desktop login is not
required. The toolchain is pinned for both rustup and mise. With mise installed:

```sh
mise install
mise run build
./target/release/elsecall install
elsecall status
elsecall machine
```

With rustup, use `cargo build --locked --release` and
`cargo build --locked --release -p elsecall-ui` instead of `mise run build`, which
builds both. Installation copies the current executable and the `elsecall-ui` window
beside it; without one there, it keeps the window installed before. Run the newly
built binary's `install` command again to update. A local build records the commit
it was built on top of (uncommitted changes are not marked), which `status` reports as `commit`, `fleet` as each member's
`build.commit`, and the window under the member's release; releases name their
version only. In a fleet, update the master this way, then run
`elsecall fleet upgrade` there to install the same build on every other member (see
"Upgrading the fleet"). No root privileges, shell-profile edits, or network
access are required by the installed application; only starting a
background-session service at boot takes a one-time root step (see sessions
below). Dependency downloads during the build require network access.

With mise, `cargo` runs through [mbx](https://mr-boxington.jdx.dev): in `mise run`
tasks, under `mise exec`, and in any shell where mise is activated. mbx caches each
compilation in `~/Library/Caches/mbx` and shares it with every checkout and worktree
of your account, so a new worktree reuses what another one already built. The first
edit to a crate there compiles that crate in full once; later edits are incremental.
`target` becomes a link to a build directory in that cache, which mbx removes when
its checkout is gone, after 30 days unused, over the disk budget, or when the disk
runs low. Elsecall admits the builds itself, so mbx's own build scheduler is off.
That directory keeps the outputs of every crate layout, feature set and profile
setting it has built, and every compilation searches them: once a checkout has
built many such variants (switching between branches that move crates, or
trying build settings), run `mbx clean` there. Its next build is a full one;
warm edits after it are often twice as fast as before it.
`MBX_DISABLE=1` runs one command with plain Cargo, as CI does; release packaging
always uses plain Cargo.

The CLI link is `~/.local/bin/elsecall`. If that directory is not on your PATH, use
`~/.local/bin/elsecall` directly or add this to your shell configuration:

```sh
export PATH="$HOME/.local/bin:$PATH"
```

A per-user LaunchAgent starts the service immediately, keeps it alive and restarts it
after a crash. Its `ProcessType` is `Interactive`, so launchd does not throttle the
service's CPU and disk I/O below the user's own processes; commands the service runs
for other members inherit that class. The service and its placed commands get a
65,536-file soft limit within the machine's hard limits. `elsecall doctor` reports
the running service's effective limit as `service.open_file_limit`. A fleet upgrade installs through the build it
replaces, so a LaunchAgent change reaches a member only with its next install:
`elsecall doctor` reports `launch_agent_current: false` until `elsecall install` runs
there. It runs in one of two **sessions**:

- **desktop** (`gui/<uid>` domain): starts at the user's desktop login and stops at
  logout. New installations use it when the account has a desktop login, except
  on a Mac that Add Mac sets up as a member, which runs in the background.
- **background** (`user/<uid>` domain, `LimitLoadToSessionType` `Background`): runs
  without a desktop login and keeps running after the ssh session that installed it
  ends. New installations in an account without a desktop login use it, for example an
  agent account reached only over ssh, and Add Mac installs every member in it.
  launchd never loads this agent on its own,
  neither at boot nor at a desktop login, so after a restart the service stays down
  until something bootstraps it. A root LaunchDaemon,
  `dev.elsecall.boot.<account>`, does that at boot, before anyone logs in (after a
  FileVault unlock): it runs as the account and only runs
  `launchctl bootstrap user/<uid>` on the LaunchAgent above. Add Mac installs it, and
  `elsecall service start-at-boot` installs it on any other Mac once; it needs an
  administrator's password, which sudo asks for on a terminal or a program pipes in
  on standard input. Updates, `fleet upgrade`, restarts and uninstalls never need it
  again.

`install` output and `doctor` report the `session`. Updates keep the current session,
except that a fleet upgrade moves a desktop-session service no one is signed in to
into the background session (see "Upgrading the fleet");
`install --session desktop|background` switches it. Asking for the desktop session in
an account with no desktop login is refused with `desktop_unavailable` before the
running service is stopped. `install`, `doctor` and `service start-at-boot` report the
boot starter as `boot_start`: `installed`, `outdated` (another build's or another
installation's) or `missing`. While a background-session installation has no current
one, `install` and `doctor` say so in `next_step`; `doctor` stays healthy, since the
service runs until the next restart. The starter does nothing for a desktop-session
agent, which the desktop login starts. Files live at:

| Purpose | Location |
| --- | --- |
| CLI link | `~/.local/bin/elsecall` |
| LaunchAgent link | `~/Library/LaunchAgents/dev.elsecall.agent.plist` |
| Executable, configuration, receipt, locks, log and socket | `~/Library/Application Support/Elsecall/` |

Installation refuses unrelated files at the CLI and LaunchAgent locations and
unsafe directory ownership or permissions. Failed startup leaves an installation
that can be diagnosed, retried with `install`, or removed with `uninstall`.

### Running unattended

A member is useful while the others can reach it. Each member reads its own settings
every five minutes, or every 30 seconds while one needs changing, and reports them in
`elsecall fleet` as `members[].status.unattended`. `elsecall doctor` shows this Mac's,
or why they could not be read in `unattended_error`:

| Field | Meaning |
|---|---|
| `sleeps_after_minutes` | Idle minutes until a desktop Mac sleeps on AC power, 0 for never; null for a laptop |
| `restarts_after_power_loss` | Whether it starts by itself once power returns; null for a Mac without the setting |
| `service_starts` | What starts the service after a restart: `boot`, `login` (a desktop-session service) or `manual` (a background-session service without its boot starter) |
| `restart_needs_password` | Whether FileVault holds a restart until someone enters a password |
| `tailscale_key_expires_at` | When its Tailscale key expires and it drops off the tailnet; null when it never does, or Tailscale did not say |

A desktop Mac that sleeps or stays off, and a service nothing starts, need attention
until `elsecall service unattended` runs there, as does a key in its last 30 days
([fleet attention](fleet-attention.md)). The command changes only what is missing,
with `pmset -c sleep 0 autorestart 1` and the boot starter, and reports what it
changed. Undo the power settings in System Settings › Energy.

## CLI contract

Commands are noninteractive. Each command writes one JSON document to stdout,
including failures. `--help`, `--version` and `skill show` are text (`skill show
--json` is JSON); foreground `serve` is a
long-running process and writes lifecycle messages to stderr. **`run` is the one
exception**: its output is the command's (see "Running commands"). Exit codes of
the other commands:

- **0:** success; for `doctor`, all checks pass.
- **1:** operation failed or `doctor` found a problem.
- **2:** invalid command or arguments, including `invalid_request`.

All JSON documents carry `schema_version: 1`. Success uses `data`; failure uses
`error` with stable `code`, explanatory `message`, and actionable `hint`. Consumers
should tolerate new fields, check schema versions, and branch on codes rather than
message text. Example health response (illustrative values):

```json
{"schema_version":1,"data":{"status":"ready","version":"0.1.0","build":"0afc244d79056507","pid":1234,"uptime_seconds":42}}
```

`build` is the running build's ID: the first 16 hex digits of the SHA-256 digest of
its executable, so two machines with the same build ID run byte-identical builds.

| Command | Result |
| --- | --- |
| `elsecall config migrate PATH...` | Import legacy repository policies into personal global settings, retaining sources and backing up the existing global file |
| `elsecall status` | API readiness, service version, PID and process uptime |
| `elsecall machine` | Hostname, OS/version, architecture, logical CPUs and cores by type, 1/5/15-minute load averages, CPU utilization, memory total/used/available in bytes, memory pressure, thermal state, machine uptime in seconds |
| `elsecall tools inventory` | This machine's tool managers, the tools installed through them and which version is the default (see [Fleet tool management](fleet-tools.md)) |
| `elsecall tools inventory --fleet` | Every member's tool inventory: this member first, then the others in roster order. A machine that has not joined a fleet is a fleet of one |
| `elsecall tools inventory --member NAME` | That member's one entry from the fleet inventory |
| `elsecall tools pins [PATH]` | The tool versions a workspace pins (mise project config, the global mise config, `.xcode-version`, `.elsecall-tools.toml`), each marked exact or not, read without running the workspace's code; PATH defaults to the current directory (see [Fleet provisioning](fleet-provisioning.md)) |
| `elsecall tools plan [--member NAME]` | On the master, each member's plan: the versions it lacks of what the workspaces runs started in, and the master's global mise config, pin, minus the exceptions; each step says which pins asked for it. Installs nothing (see [Fleet provisioning](fleet-provisioning.md#delivery-2-a-plan-per-member)) |
| `elsecall tools provisioning [--member NAME]` | On the master, what its provisioning loop knows of each member: in step with the pins, applying, waiting, behind, or needing a person, and the steps it holds back. The loop plans and installs each member's tools by itself when pins or installed tools change, and marks members awaiting provisioning ready (see [Fleet provisioning](fleet-provisioning.md#delivery-6-keeping-members-in-step)) |
| `elsecall tools provision NAME` | On the master, plan and install one member's tools now instead of at the loop's next look |
| `elsecall tools exceptions [--member NAME]` | The exceptions to the pins in `fleet-tools.toml` that apply to every fleet member, or one (see [Fleet tool management](fleet-tools.md#exceptions)) |
| `elsecall tools leave-out TOOL [--member NAME]` | On the master, leave a tool's pins out on every member, or one. `TOOL` is `mise:<name>`, `xcode`, or `simulators:<platform>` |
| `elsecall tools set TOOL VERSION --member NAME [--install-only]` | On the master, keep exact versions on one member instead of what the pins ask for |
| `elsecall tools unset TOOL [--version VERSION] [--member NAME]` | On the master, remove an exception, or one version of a member's exception |
| `elsecall worktrees [--outcome OUTCOME] [--summary]` | The latest report on which git worktrees of this Mac nobody needs any more, and why (see [Worktree report](#worktree-report)) |
| `elsecall worktrees scan` | Start a scan for that report, or join the one pending. Returns immediately |
| `elsecall worktrees keep [PATH]`, `unkeep PATH` | Always keep a worktree or every worktree in a folder, or stop doing so. Without a path, list what is kept |
| `elsecall doctor` | Installation integrity, launchd registration, API connectivity, relevant paths and recovery guidance |
| `elsecall skill show [NAME]` | The agent guide matching this binary, or its topic NAME, as text (see "Agent skill") |
| `elsecall skill setup [--agent AGENT] [--dry-run] [--force]` | Install or update the agent skill for the coding agents on this machine |
| `elsecall skill status` / `remove [--agent AGENT] [--dry-run]` | Whether each agent has the skill; remove what Elsecall wrote |
| `elsecall skill install [--dir PATH]` | Write the whole skill folder for an agent `setup` does not know, and print where |
| `elsecall service restart` | Stop/start the registered service and wait for readiness |
| `elsecall service start-at-boot` | Install the root boot starter that brings a background-session service back after a restart without a login; asks for an administrator's password once (see the sessions under "Build and install") |
| `elsecall service unattended` | Keep this Mac available with no one at it: on a desktop Mac, no sleep when idle and a restart after a power cut; for a background-session service, the boot starter. Asks for an administrator's password when something has to change (see "Running unattended") |
| `elsecall install [--open]` | Install/update and wait for readiness; set the agent skill up for the coding agents found (see "Agent skill"); in a desktop session, put the fleet window in place as an app and, with `--open`, open it (see "Desktop UI") |
| `elsecall uninstall [--force] [--keep-mise]` | Stop the service, remove its installation, window and agent skills, and remove Elsecall's request from mise's global configuration (see "Uninstall") |
| `elsecall run [options] -- COMMAND...` | Run a command once this machine has room, passing its I/O, signals and exit code through (see "Running commands") |
| `elsecall lease acquire [options]` | Wait for capacity, then hold it for the calling script (see "Admission and leases") |
| `elsecall lease release [RUN_ID]` | Release one lease, or every lease of the calling script |
| `elsecall runs [--limit N]` | This machine's capacity, use, queue and load, and the latest run and lease records (default 50, at most 500) |
| `elsecall explain RUN_ID` | One record in full, with the admission decision and its inputs |
| `elsecall trace export [--since D] [--member M] [--output FILE]` | A versioned workload trace with resource-demand and contention inputs ([harness contract](tuning-harness.md)) |
| `elsecall simulate --trace FILE [--set KEY=VALUE ...] [--seed N] [--fidelity] [--day YYYY-MM-DD]` | Offline deterministic fleet simulation through the real scheduler, with sensitivity and recorded-day fidelity results |
| `elsecall replay [--since D] [--set KEY=VALUE ...]` | This member's recorded placement decisions scored again under changed parameters: which flip, and the estimated effect (see "Tuning scheduling") |
| `elsecall report [--since D] [--member M] [--label PATTERN]` | How the fleet did over a period and how accurate estimates were, from every member's records and load history, with findings (see "Fleet reports") |
| `elsecall fleet` | Every member's reachability, role and machine state, fetched over the authenticated tailnet channel, and what needs attention (`attention`, see [Fleet attention](fleet-attention.md)) |
| `elsecall copies` | The copies of other members' workspaces this machine holds, their object stores and sizes, free space and recent removals (see "Housekeeping of copies") |
| `elsecall copies prune [--dry-run]` | Run a housekeeping pass now, or report what it would remove |
| `elsecall fleet identity` | This member's name, public key, tailnet endpoints and member code |
| `elsecall fleet add <host> --user <account> [--approval-wait 10m] [--xcode-privileges]` | On the master: add a Mac over SSH, with the account's password on standard input; `--xcode-privileges` also lets Elsecall install Xcode there (see "Adding a Mac") |
| `elsecall fleet nearby [--browse 2s] [--exclude-this-mac]` | The Macs on the local network, whether Remote Login is on, and which are members (see "Finding Macs nearby") |
| `elsecall fleet unlock <name> --user <account> [--host ADDRESS] [--wait 5m]` | Unlock a member that restarted with FileVault on, over SSH on the local network, with the account's password on standard input (see [Unlocking a member](unlock-member.md)) |
| `elsecall fleet forget-host-keys <name>` | Trust the SSH host keys a member reports from now on, for `fleet unlock` on this Mac, after macOS was installed anew there |
| `elsecall fleet enroll <code> [--awaiting-provisioning]` / `join <code>` | Enrol another machine (on a member), then join (on that machine) |
| `elsecall fleet ready <name>` | Mark a member awaiting provisioning ready, so placement may give it work |
| `elsecall fleet remove <name>` / `leave` | Remove a member (on another member), then forget the fleet (on that machine) |
| `elsecall fleet move-master <name>` | Move the master role, updating every member |
| `elsecall fleet check-authority <name>` | Ask a member whether it accepts placement authority from this member |
| `elsecall fleet sync` | Bring every member to this member's roster after a forced change or a conflict |
| `elsecall fleet macos-update plan`, `status`, `apply`, `clear-pending` | On the master, inspect Apple's update offers, roll out one macOS build and verify each reboot (see [Updating macOS](#updating-macos)) |
| `elsecall fleet upgrade [--member NAME] [--wait 5m] [--executable PATH]` | On the master: install its build on every member (or one), each restarting, confirming readiness and rolling back on failure (see "Upgrading the fleet") |

Load averages measure system demand over time, **not CPU utilization percentages**.
`cpu_utilization` is the busy fraction of all logical CPUs (0 to 1) since the
previous sample, which the service takes about once a second; it is null until two
samples exist. `cores` splits logical CPUs into `performance` and `efficiency`
cores; machines without core types report all as performance cores.
`memory_pressure` is macOS's own verdict (`normal`, `warning`, `critical`) and
`thermal_state` its thermal pressure level (`nominal`, `moderate`, `heavy`,
`trapping`, `sleeping`). On macOS, `memory_room.available_bytes` estimates what
new work can take before more compression or swapping. Elsecall counts free
pages (including speculative pages) plus the larger of the inactive and
purgeable counts, capped at physical memory. The two counts can overlap and
macOS does not report by how much. Compressor pages are already outside those
counts. `memory.available_bytes` uses the same sample when available and falls
back to sysinfo if it is missing. It need not equal total minus used. OS version and
hostname may be null when the OS does not provide them. Machine data is sampled on
request, with no history. `status` tests API health independently of whether machine inspection
succeeds. Requests time out after three seconds, except `elsecall tools inventory`,
which waits 150 seconds while the service reads this machine's tool managers.
`elsecall tools inventory --fleet` and `--member` wait 170 seconds, longer than
the 150 seconds each other member is given. Startup readiness
has an overall eight-second deadline after launchd accepts the registration.

## Admission and leases

Every run and lease is a **work request** admitted by this machine's service. A
request has a **size** in weighted cores (`--size`) and a **label** (`--label`, free
text such as `test FeatureModule`, used for history and diagnostics). The first label
rule in the personal `workloads.toml` that matches the label supplies whatever
the flags leave out (see "Workload configuration", and "Precedence" in
`elsecall skill show integrate`). Without a
declared size, from `--size` or the rule, a run's size is **learned** from its
label's recent runs, else 1 (see "Learned sizes").
Admission never overcommits: work starts only if its size fits the free capacity,
and keeps that capacity until it ends. While the machine is saturated by load
Elsecall did not start, overloaded, or under memory pressure, nothing new starts.
Outside load is the CPU utilization averaged over about three seconds minus the
share of the weighted cores that Elsecall's grants hold; saturation means at least
90%. A machine is **overloaded** when its CPUs are at least 90% busy and its
one-minute load average is at least 5 threads per logical CPU
(`admission.overloaded_load_per_cpu`), however many cores Elsecall's grants hold:
grants starved behind outside work use far less than they hold, so outside load
alone would read low just when the machine is most crowded. The gate then reads
`{"verdict": "saturated", …, "load_per_cpu": 28.0}` in `runs` and `explain`
(a sustained one also in `fleet`'s `blocked`), and a request whose hold limit runs out fails with `fleet_busy`: "the
member is overloaded: 28.0 threads running or waiting for each CPU at 100% CPU".
Members on builds without the rule read an overload as an ordinary saturation.

A closed gate does not reopen at the first calm sample: it waits until the machine
has stayed below every threshold with a margin (outside load a tenth below
saturation, the load average a fifth below an overload, memory pressure below the
blocking level) for `admission.reopen_after` (30 s). Each time it closes again
within three minutes of reopening, the wait doubles, up to
`admission.reopen_after_max` (8 min). After ten calm minutes it drops back to the
start. A gate whose samples stop closing it reopens after the longest wait even
if the machine never looks calm. While it waits, `runs` shows the reason it
closed, and `fleet_busy` says "the load has eased, and the gate reopens once…".
For `admission.ramp_for` (1 min) after reopening, work starts one request per
`admission.ramp_interval` (10 s), so each start shows its cost before the next.

Memory is a second budget beside cores. Each request is charged the memory it is
expected to need at its peak. Elsecall samples each run's process tree every 5 s
and records the peak in `explain`'s `resource_use.peak_memory_bytes`. It takes the
highest of the label's last 16 measured peaks on this member within
`estimates.recency` (14 days by default) and adds 10%. The charge is capped at
85% of the member's total memory. A label with no such peaks has no charge and
relies on the memory-pressure gate. A request waits while its charge exceeds
the memory available, less a 5% reserve
(`admission.memory_reserve`) and less the growth running work is still expected
to show. Placement treats a member its memory does not fit as unable to start
it, so the request goes to a member with room: the master checks its own memory
before scoring, and a member that refuses an offer for memory is left out
until work it held then has ended there, or for 2 minutes at most. Work that
fits no member waits in the master's queue in its turn. A request starts anyway
when nothing else runs or after waiting 10 minutes for memory; after that,
placed offers carry the spent patience and members admit them as they would
local work. `fleet_busy` then names the memory it expects to need and what is
free.
`admission.memory_admission = false` turns this off.

A label's learned size raises a smaller declared `--size`, and never lowers one
(`estimates.raise_declared`). CPU time counts only the command's own processes,
not the simulators and daemons it starts, so history can show that work needs
more than it declares, never less. `explain` shows the declared size as
`resource_use.declared_size`.

- **Interactive** requests (the default) start in arrival order. A request that
  does not fit blocks those behind it, so large requests are never starved. Each
  waits at most its **hold limit** (`--hold-limit 90s`, else `ELSECALL_HOLD_LIMIT`,
  else the label rule's); by default ten minutes minus the label's median run time
  over its last 20 completed requests, at least 30 seconds. Then it fails with
  `fleet_busy`, whose `details` hold `retry_after_seconds` and the `running` work,
  and whose hint says what to try.
- **Deferrable** requests (`--deferrable --deadline 30m --at-deadline start|skip`;
  the deadline may also be an RFC 3339 time) start only while no interactive work
  waits. A label rule may make a label deferrable; `--interactive` overrides it. At the deadline, `start` moves the request ahead of interactive work (it
  still waits for room) and `skip` fails it with `deadline_skipped`.
- A request larger than the machine's capacity fails at once with
  `request_too_large`.

A **lease** holds capacity for a section of a script's own work. It belongs to the
**holder**, by default the process that ran `elsecall` (the calling script), and
ends when released or when the holder exits, even by SIGKILL:

```sh
elsecall lease acquire --size 4 --label "test FeatureModule" >/dev/null || exit 1
make -j4 test
elsecall lease release >/dev/null
```

Inside `$(...)` or a subshell, the parent is a short-lived shell: pass
`--holder $$` so the lease belongs to the script. Acquire prints `state` and the
grant (`run_id`, `member`, `size`, `nested_in`, `waited_ms`, `placement_note`); `release RUN_ID`
releases one lease. `state` is `granted`, `nested`, `reused`, `unmanaged` (the
service was unavailable and the caller chose to run anyway, see "Integrating a
consumer") or `off` (`ELSECALL=off`); without a lease, `run_id` and the grant's
other fields are null. Release prints `state` (`released`, `unmanaged` or `off`)
and the `released` IDs.

**Acquiring again.** A holder that already holds an active lease and acquires
again, as a script that re-execs itself for a retry does, gets that same lease
back at once: `state` is `reused`, `waited_ms` is 0, nothing queues and no new
record is made; the record counts it in `reacquired`. The lease keeps its size
(a larger request adds a warning to the record). Acquires are not counted: one
release, by ID or by holder, ends the lease, and so does the holder's exit. So a
section inside the same process (a shell function, or `sh -c 'elsecall lease
acquire'`, which execs straight into `elsecall`) shares the outer lease, and its
release ends the outer lease too. Acquire from a child process instead to get a
separate nested lease. Two acquires that are both still waiting are separate
requests.

**Nested requests.** A request from a process that already runs inside a lease
or run (any descendant of its holder) is admitted at once, without queueing behind
other work, and shares the outer grant's capacity. The outer capacity stays in use
until every nested request has ended too. A nested request larger than its outer
grant still runs within it, and its record carries a warning.

**Records.** Every request leaves a record in `records.sqlite` in the state
directory: the request, every decision with this machine's capacity, use, queue and
load at that moment, waiting and run times, and the outcome. Records never contain
command arguments or environment values; labels are stored as given. Ended records
are deleted after 30 days. Leases and runs whose holders survive a service restart
keep their capacity. When the service stops, queued requests end at once and their
callers receive `service_unavailable`. **A handover is the exception:** while an
install, release update or fleet upgrade replaces the service, `run`, `lease acquire`
and `lease release` wait for the new service and ask it again, up to five minutes
per handover, instead of failing. That covers a request the stopping service turned away, one made
while no service answers, and one an update's closed admission refused with
`update_in_progress`. The wait is said once on stderr; scripts and agents see only
the new service's answer. A handover is recognized by the installation lock's
holder, recorded in the lock by process ID and start time while it holds it, still
running; a service that is merely not running still fails at once. A retried
request gets a fresh hold limit.
Hold limits and deadlines follow the wall clock, so they pass on time after the
machine sleeps.

**Staying awake.** While a member has a run or lease running or waiting, and for a
minute after, its service holds off idle sleep (a `PreventUserIdleSystemSleep`
assertion, as `caffeinate -i` takes; `pmset -g assertions` lists it). A placed run
holds it on both members: one that slept would go silent, which ends the run. The
member that runs it also holds `NetworkClientActive`, which on AC power keeps up a
Mac that had only woken briefly for the network. It works on battery too, and the display may still sleep. Closing a laptop's lid,
choosing Sleep or running out of battery still puts the Mac to sleep, and an idle
member sleeps as its settings say. Elsecall's own passes count only while they run.

**Learned sizes.** Elsecall measures each run's CPU time, including every process
the command waited for, as the command exits. A run that declares no size (neither
`--size` nor a label default in `workloads.toml`) gets the upper quartile of its
label's recent average busy cores (CPU time over run time), rounded up to half a
core. Only completed runs of at least a second from the last 14 days count, at most
the latest 20, and at least 3 are needed; until then the size is 1. A learned size
never exceeds the member's capacity. `explain` shows `size_basis` (`declared`,
`learned` with its sample count, or `default`) and each run's `cpu_ms`.

**Speed.** Each member measures one core's speed about every ten minutes with a short
compile-like workload timed by the measuring thread's own CPU clock, so other
processes' load does not lower it, and reports the best of its last six
measurements as `speed` in `elsecall runs` (about 1 for an M4 Pro performance core).

## Running commands

`elsecall run [options] -- COMMAND [ARGS...]` admits the command as a work request
(the options of "Admission and leases", plus `--pinned`, `--placeable`,
`--member NAME`, `--status-file PATH`, `--run-id-file PATH` and
`--when-unavailable run|fail`) and runs it once it may start. The command behaves as if run
directly:

- It runs as a child of `elsecall` with the caller's stdin, stdout and stderr,
  environment, working directory and process group, so output is byte for byte,
  stdout and stderr stay separate, and `2>&1` keeps their order.
- Elsecall adds `ELSECALL_RUN_ID`, `ELSECALL_MEMBER` and `ELSECALL_ADMISSION`
  (`granted` or `nested`), and for a granted run `ELSECALL_CORES`, the grant's
  size in whole cores (rounded up). Use it to size `-j` or worker counts. These
  replace inherited values, and nothing else changes.
  Unmanaged and `ELSECALL=off` runs add only `ELSECALL_ADMISSION` (see "Wrapping a
  whole script").
- Interrupt, termination, hangup, quit and user signals sent to `elsecall` are
  forwarded to the command. `elsecall` exits with the command's exit code, or dies
  of the same signal the command died of.
- Elsecall prints nothing on a successful pass-through, whatever the command's exit
  code. The one exception is the `unmanaged` notice line written before a command
  that runs without admission because the service is unavailable.

**Elsecall's own failures** (invalid options, a command that cannot be found,
`command_not_found` when a placed run's member lacks it, `service_unavailable`, `fleet_busy`, `request_too_large`, `deadline_skipped`,
`member_unavailable`, `config_sync_failed`) exit **125** and write two lines to stderr. The first is the
**failure line** ("Failure lines" in `elsecall skill show integrate`), which says
what happened and exactly what
to do; the last is the error envelope
`{"schema_version":1,"error":{"code","message","hint","run_id",...}}`, with `run_id`
null when no record exists. The command did not run, except when waiting for it
failed and its outcome is unknown. Since a command may exit 125 itself,
`--status-file PATH` writes the outcome as JSON: `{"data":{"state":"exited",
"exit_code":125,...}}` for the command's own exit, `{"error":{...}}` for Elsecall's,
including for invalid options. The file reads `waiting`, then `running`, while the
run is in progress. Its `data` carries `run_id`, `member` and `admission`:
`granted`, `nested`, `unmanaged` or `off` (the last two with `run_id` and `member`
null). If the file cannot be written after the command ran, Elsecall
still exits with the command's status and writes one
`{"schema_version":1,"warning":{...}}` line to stderr. Interactive runs stop
waiting with `service_timeout` if the service has not decided 30 seconds after the
hold limit.

Runs default to pinned, unless the label rule sets `placement = "placeable"`;
`--pinned` overrides the rule. `--placeable` (or such a rule) lets the master choose
the member (see "Placement"); `--member NAME` requires one (see "Running on another
member"). Deferrable runs can use either placement option. The master tracks one deadline across member changes. At the deadline, `skip` ends a waiting run and `start` raises its priority until a member has room.

For deferrable work, placement prefers a member that can admit it now. The
master must grant a `skip` run before its deadline. If a worker has reserved
capacity but its acceptance arrives late, the caller receives `deadline_skipped`.
The command never runs and the unattached reservation lapses after 15 seconds.
An admitted remote run has up to 24 hours to
finish workspace transfer and start its command.

If `elsecall` itself is killed with SIGKILL while the command runs, the command
keeps its capacity until it exits.

## Placement

`elsecall run --placeable [options] -- COMMAND` on the master runs the command on the
member with the **earliest expected completion**, weighed for the room it would
leave there, in that member's copy of your
working tree as described under "Running on another member". On any other member,
outside a git working tree, or in a fleet of one, it runs on the calling member and
its record says why. `--member NAME` always overrides the choice.

For a simulator test, `elsecall run --ios-runtime 18.6 -- COMMAND` makes the
run placeable and requires an installed, Ready iOS simulator runtime of that
exact version. Add `--ios-runtime-build BUILD` for an exact Apple runtime build.
Elsecall checks inventory at admission and scores only members that confirm a
match. It waits up to 3 s for the answers, less when the hold limit or deadline is
sooner; once a member has confirmed, the others get a quarter of the time left.
Before releasing the grant, it checks the chosen member again, so a
queued run fails if its runtime was removed. A missing or unreadable runtime is explained in the placement decision.
When no candidate qualifies, the request fails with `runtime_unavailable`;
`explain RUN_ID` gives the reason. The requirement also holds when ordinary
placement can only run locally. Create or lease the simulator inside the
placed command so it belongs to the member Elsecall chose.

A candidate's expected completion is **wait + sync + run**:

- **Wait:** until enough of its capacity is free, from its running work's expected
  remaining time and the requests queued ahead. Each member's reserve is already
  outside its capacity. A member saturated by outside load, overloaded or under
  memory pressure, or whose copy of this workspace another run is using, is never chosen. Running
  work (runs and leases, here or placed) ends at the run time its member expects
  (its label's median); else at what history expects of its whole run on that
  member, by the same chain as **Run** below (its label, converted, its family);
  else, with no estimate at all, it is assumed to run 60 s more, or half the time
  it has already run once that is longer: the longer work has run, the longer it
  is likely to keep running. Work that has run past its estimate is treated as
  work without one. Queued work without an expected time counts 60 s.
- **Sync:** none on the calling member. Elsewhere it is learned from earlier syncs of
  this workspace to that member, or of first syncs of the same repository, or a prior:
  3 s for a warm copy, 30 s for a first sync where the repository's history is already
  there, 120 s otherwise.
- **Run:** from the first of these with enough history (three runs by default,
  warm and cold apart), else 60 s of work at speed 1 divided by the member's speed:
  1. **label**: the label's own runs on that member;
  2. **converted**: the label's runs on every member, converted to this one;
  3. **plan**: for a request that declares a sequential plan of `n` units
     (`--workload`), a line of run time against units, fitted through the
     latest runs of its label and family whose wrappers reported the units they
     covered (`elsecall workload observe`), at `n`: a fixed overhead plus time
     per unit, each the median over the runs, so that a 39-module batch is not
     estimated from single-module runs. It needs three such runs in at least
     two sizes. Only the label's runs of the same plan size count as its own;
  4. **family**: for a label with too few runs anywhere, the runs of other labels
     that matched the same `workloads.toml` rule (its family, such as every
     `acme test *`) on that member, else on every member, converted. Runs under
     a second are left out of a family: a no-op says nothing about its family's
     work. The label's few runs count for themselves, and the family's median
     stands in for the ones it lacks: with one of three, the estimate is the
     geometric mean of that run and the family's median twice. A label no rule
     matched has no family.

  Runs convert between members by the ratio of their run times on labels both
  have run three times or more (each median at least a second; labels of the
  same family first; learned again each minute), else by their measured speeds. A
  cold copy runs a cold build: learned from cold runs, else three times the warm
  estimate. A cold estimate from further from the label than the warm one (a
  family's cold runs against the label's own warm runs) is not used. When outside
  load and running work leave fewer idle cores than the size, the run is assumed
  proportionally slower.
- **Losses:** a placed run whose connection is lost is stopped on its member and
  nothing it did comes back, so it has to run again from the start. On another
  member, sync and run are therefore weighed by how often that member lost runs
  placed on it: with `λ` lost runs per hour of placed work there over the last
  24 hours, counted over at least an hour of it, work of `t` hours takes
  `(e^(λt) − 1) / λ` on average. At one loss an hour, two minutes of work takes 2%
  longer and an hour of it 72%, so a member that keeps losing runs still takes
  short work but long work stays where it cannot be lost. `explain` shows the
  factor and the losses it rests on. The calling member loses nothing, and runs lost
  through its own fault do not count against the other: those its own service restart
  ended, those lost while it slept or stood still for 5 s or more, or within 30 s
  after, and those lost while it had ten or more threads running or waiting for each
  CPU. The run's `placed.lost_while` says which. Nor do runs lost within 10 s of a run
  on another member, as this Mac or the network to both is the likelier cause.
- **Strain:** the choice between members then counts the room the work would leave
  its member. An expected completion says how soon one run ends, not what the run
  does to a Mac with few idle cores or little memory left: the next build or a
  memory spike overloads it while another member sits idle. Placement tries to
  leave half of a member's weighted cores idle (`cpu_headroom`, against outside
  load averaged over a minute and the work Elsecall has there) and 30% of its
  memory available (`memory_headroom`, once this work and what already runs reach
  their expected peaks, with whatever is queued ahead of it). A completion weighs up
  to twice as much with no idle core left and as much again with no memory left, in
  proportion in between. Strain chooses between members that can start the work now:
  it is no reason to queue for a roomier one, so a member the work would wait for
  weighs at least as much as the least strained that could start it. The
  expected completion that is reported stays unweighed; the candidate's `strain`
  holds the `factor` and the `cpu_room` and `memory_room` that are short, and its
  `why` ends with them. A member that reports no memory is weighed by its cores.
  What the work needs is the median of the latest 16 measured peaks of its label's
  successful runs on every member, which come back to the master with each placed
  run's exit, so one spike does not keep a label off a smaller member that usually
  runs it well. Admission on each member still charges the highest peak measured
  there. A label nobody has measured counts for no memory of its own.

A candidate is eligible when it can start (wait + sync) within what is left of the
hold limit. The calling member keeps the work unless another member completes earlier
by at least 10% (at least 2 s, at most 15 s: what leaving costs does not grow with
the work), both weighed for strain. These numbers, the priors and the gate thresholds are
the defaults of the master's `config.toml` (see "Service configuration"). A new workspace therefore stays on the caller unless
the caller cannot start it in time or is clearly worse off. Every second, the master
asks each member for a fresh quote and scores waiting requests again, oldest first;
a request moves when its place can no longer start it in time, or when another member
can start it now and completes earlier by the same margin. So a request waiting
behind long-running work without an estimate moves to an idle member as soon as
its assumed wait grows past that member's completion by the margin, well before
its hold limit. A new request waits at
most 750 ms for members' answers and uses a slower member's previous answer; a
member that cannot be asked is left out and named in the decision: its `reason`
names each such member and why, as in "macbook-pro was left out: it runs another
build and refuses work from this one (version_skew); run elsecall fleet upgrade on
the master."

Before the run starts on another member, the master brings that member's synced
configuration up to date (see "Running on another member"). If that fails, placement
leaves the member out of this request and places it again at once, within the same
hold limit: on another member, or on the calling member, which needs no sync. A
placeable run fails with `config_sync_failed` only when no member it could ever run
on is left, such as a size only that member can hold, or when the hold limit passes
while the sync is still running. The record's `fallbacks` lists each
member left out (`failed_sync`: `member`, `duration_ms`, `cause`) with
`decided_at`, where the request went instead (`moved_to`) and why (`reason`). The
decision's `reason` ends with the members left out, and `fleet_busy` names them
too.

When no member can start it within its hold limit, the run fails with `fleet_busy`:
the message says why each member could not, `details.members` lists them,
`details.running` lists what runs where, and `details.retry_after_seconds` is the
earliest any member is estimated to be able to start it. A size larger than every
reachable member's capacity is `request_too_large` at once.

`explain` shows every candidate with its state at decision time and an `estimate`:
its speed (and whether it was measured), the copy (`caller`, `warm`,
`cold_with_history`, `cold`), outside utilization, when it could start, and the
wait, sync and run seconds with where each came from (`run_from` names the source,
such as `family_runs` with its `samples` and the label's own `label_samples`, or
`fleet_runs` with how many runs it converted by learned ratios and by measured
speed, and its `level`: `label`, `converted` (the label's runs elsewhere), `family`
(on the member or converted) or `prior`), then the expected completion
and whether it was eligible. The decision's `reason` says why the winner won, or why
none could take the work. Each candidate's `inputs` hold the rest of what it was
scored with (speed, utilization, the work holding and queued ahead of its capacity,
its `outside` load over the last minute and the share of its memory that would be left
as `memory_left`, its copy, what history said as `learned`, and the thresholds of its own gate as
`admission`). Each piece of running work in `holding` has its `size`, the
`remaining_ms` its member expected, how long it had run (`elapsed_ms`) and, when its
member expected nothing, `learned_run`: the whole run history expected, as `ms`
with its source (`from`, `samples`, …), and `cold_from_warm` when a cold copy took
its warm estimate times `cold_run_factor`. A wait behind work that is not its member's expectation says so
in the candidate's `why`: "wait 322 s behind running work: 9 cores 644 s in, 322 s
more (no estimate)". `scoring` holds the size, the hold
limit left and the scoring's own winner, `parameters` the values used, and
`arrival` what the first scoring expected of each candidate, so a decision can be
re-scored exactly. `arrival` also holds that scoring's size and hold limit left,
and each candidate's `state` and `inputs`, so `elsecall replay` can re-score the
scoring that decided where the request went first. `elsecall runs` lists each run's `placement`,
`calling_member`, `member`, `placed` (side, members, warmth, sync time) and `reason`;
a placeable request still waiting carries the `reason` of its latest scoring, or
"It waits on NAME." while that scoring's winner cannot yet take it from there, with
the members left out either way.

## Fleet reports

`elsecall report [--since 7d] [--member NAME] [--label PATTERN] [--bucket DURATION]`
answers, as one JSON document, how the fleet did over a period and how accurate
scheduling's estimates were, with a short list of the most notable problems. Run
it on any member. It reads this member's requests and load history and asks every
other member for theirs over the authenticated member channel, all at once. A
member that cannot answer is named with `records_error` or `load_error` and an
`incomplete` finding; the rest of the report stands. One that cannot say which
outside processes held its gate closed is named with `outside_error` only: the
report then names no processes for it.

- `--since`: a duration back from now (`7d`, `12h`) or an RFC 3339 time, at most 30
  days ago, as long as records and load history are kept. Default `7d`.
- `--member NAME`: only requests the member made or ran, and only its load. An
  unknown name is `invalid_request`, which lists the members.
- `--label PATTERN`: only requests whose label matches the glob (`*`, `?`), as label
  rules match. Load is not per label, so every member's load stays.
- `--bucket DURATION`: the width of each `series` point, from `1m`. Default a 24th of
  the period. Points are whole fine buckets (below).

The report uses `definitions: 9`, which adds the `outside_process_old_copies`
finding. The number changes when a metric definition changes. Version 8 added the load
average to members' `load` and `series`, members' `overload`, and the
`overloaded_while_room` and `overloaded` findings. Version 7 added
members' `outside_warnings` and their findings. Version 2 judged
`speed_conversion` against learned ratios and added `run.by_level` and `backtest`.
Version 3 added `leftovers` and `heavy_leftovers`. Version 4 excludes synthetic
rehearsal requests from request, leftover and accuracy metrics while retaining
actual machine load. Version 5 added measured run phases. Version 6 added members'
`blocked`, `blocked_queues` and `outside_error` and their findings.

- **Which requests.** Those made in the period. Each counts once, on the member it
  was made on; that member reports where it ran, so the member side of a placed
  run is not counted again. Requests recorded under a machine's host name before
  it joined the fleet count under its fleet name. **Nested** requests ran inside
  another grant without admission; they count only in `requests`.
- **Times.** A wait runs from request to start; for a placed run, to the member
  admitting it, before the sync. The existing work and accuracy metrics use
  grant-held time less recorded workspace sync. Measured execution is available
  in `run_phases`. Percentiles use nearest rank and means are arithmetic.
- **Fine buckets.** Members' load is compared in buckets of whole minutes,
  aligned to the epoch on every member, as narrow as 1,000 of them over the period
  allow: 1 minute for an hour, 2 for a day, 11 for a week (`period.fine_seconds`).

`period`: `since`, `until`, `fine_seconds`, `series_seconds`. `filters`: `member`,
`label`.

`fleet`, over the requests the filters keep (`this_member`, `master`):
- `requests`: `total`, `runs`, `leases`, `nested`, `started`, `unfinished`, and
  `failed` by failure code (`cancelled` included), before or after starting; past 20
  codes, the least frequent are summed as `other`.
- `fleet_busy`: `count`, `of` (interactive requests that were decided, nested ones
  aside) and `rate`.
- `placement`: `pinned` and `required` requests, and of placeable ones that
  started, `placeable.started`, `on_calling_member`, `elsewhere`, `by_member` and
  `run_prior`, those whose run estimate where they ran was the prior.
- `waits`: `interactive` and `deferrable` (which waits for idle capacity by design),
  each with `count`, `mean_seconds`, `p50_seconds`, `p90_seconds` and `max_seconds`.
- `run_phases` separates `local` and `remote` runs. Each distribution counts
  only runs with a measurement for that phase. `remote_failures` counts
  attributed failures and output-return warnings by phase.
- `balance`, always over every member, compared fine bucket by fine bucket where
  at least two members sampled (`periods`): `cpu_spread_mean`, the mean gap
  between the busiest and the idlest member's CPU; `imbalanced_share`, the share of
  periods with one member at 80% CPU or more and another at 30% or less;
  `fastest_member`, by mean measured speed; and
  `fastest_idle_while_queued_seconds`, sampled time in which the fastest member
  held no Elsecall work and its gate was open while another member had
  interactive requests queued (deferrable work such as housekeeping waits by
  design; history from before this version counts every queued request).
- `fleet_error`: why this member could not list the fleet's members, when it is
  enrolled; the report then covers this member alone.

`members`, each with `master`, `this_member` and `records`: `requests` read,
`truncated` past 50,000, and `dropped`, requests another member sent that named a
machine outside the fleet as where they ran:
- `load`: `sampled_seconds`; `cpu_mean` and `cpu_p95` (of the fine buckets);
  `outside_mean`; `elsecall_share`, the share of weighted cores Elsecall's grants
  held; `queued_max`; `busy_seconds` with Elsecall work; `saturated_seconds` and
  `saturated_share`, of the gate closed by outside load; **work while saturated**,
  `saturated_busy_seconds` and its share of `busy_seconds`,
  `saturated_busy_share`; `memory_pressure_seconds`; `worst_memory_pressure` and
  `worst_thermal_state`. Means weigh each sampled second alike. Utilization stops
  at a full machine, so the load average tells a busy member from an overloaded
  one: `load_sampled_seconds`, the seconds that kept it (none from members on
  earlier versions or minutes from before it was kept); `load_per_cpu_mean`,
  `load_per_cpu_p95` (of the fine buckets) and `load_per_cpu_max` (the highest a
  minute reached), threads running or waiting for each logical CPU; and
  `overloaded_seconds` and its share of `load_sampled_seconds`,
  `overloaded_share`: fine buckets with CPU at 90% or more and 2 or more threads
  for each logical CPU, when work queued for CPUs and everything there ran slower.
  macOS counts more than running threads (a member at a quarter of its CPU has
  read above 1 thread a CPU), and the average trails by about a minute, so 2
  leaves margin for both.
- `overload`: null unless the member was overloaded in some fine bucket. Then
  `seconds` overloaded; `peak_load_per_cpu`, the highest of those buckets'
  minutes; `logical_cpus`; `load_mean`, threads running or waiting on average
  then; `elsecall_cores_mean`, the weighted cores Elsecall's grants held then; and
  `outside_share`, the share of the load beyond them, from work Elsecall did not
  admit or admitted work using more than its size. `while_room` lists the other
  members that had room in those buckets (CPU at 50% or less, no memory pressure)
  and for how many `seconds`. `work` counts the requests of the label filter that
  ran there during those buckets, by how they came to run there: `pinned`,
  `leases`, `placeable` (placement chose it) and `required`, and `labels`, the 5
  label and `how` pairs with the most `requests`. Nested requests and Elsecall's
  own internal work are left out.
- `speed`: the measured speed in the first and last fine buckets (`first`,
  `last`, each the midpoint of its bucket's range), its `min` and `max`, and
  `drift`, (max − min) / max.
- `blocked`: the longest stretch of consecutive fine buckets in which outside
  pressure closed the member's gate for 90% or more of the sampled seconds, with
  at least half of each bucket's time in the period sampled, so the member
  admitted nothing: `since` and `until` (within the period), `seconds`, `cause`
  (`memory_pressure` or `cpu_saturation`, whichever closed the gate longer),
  `memory_pressure_seconds`, `saturated_seconds`, `outside_mean` and
  `worst_memory_pressure`. The gate's CPU saturation is outside load by
  definition; memory pressure counts as outside only in buckets where Elsecall
  work held cores for 10% or less of the sampled seconds, since Elsecall's own
  work may have caused it. A bucket missing from the history ends a stretch.
  `outside` lists the outside processes the member named for the blocked episode
  of the same cause that overlaps the stretch the longest (see "Outside
  pressure"), leading first, as last sampled: `name`, `pid`, `owner`,
  `resident_bytes`, `footprint_bytes` where readable, `cpu_cores` and
  `uptime_seconds`; empty when it named none.
- `blocked_queues`: per label, longest first, requests that waited for admission
  on this member (pinned there, or required there and started; placeable requests
  wait for any member) for an hour or more within the period, while outside
  pressure, as for `blocked`, closed its gate for 90% or more of the sampled time
  they waited, with at least half of that time sampled (each bucket weighted by
  its overlap): `label`, `requests`, `longest_wait_seconds`, and of the longest,
  `requested_at`, how it `ended` (`{"state": "started"}`, `{"state": "queued"}`
  when it still waited at the end of the period, or `{"state": "failed", "code":
  …}` with the failure code or `cancelled`), the `cause`, and `outside`, as for
  `blocked`, over that wait. Elsecall's own internal work and nested requests are
  left out.
- `outside_error`: why the member could not say which outside processes held its
  gate closed or warn about any, such as a member on an earlier version.
- `outside_warnings`: the early warnings about outside processes (see "Fleet",
  "Early warnings") that held at some time in the period, the longest-held first,
  each as `elsecall fleet` shows it, with `until`, when it last held (absent when it
  still held at the period's end), and `hours`, how long it had held from `since` to
  then. At most 200 per member.
- `work`: `runs` and `leases` that ran there, `core_seconds` (size × run time of
  completed work) and its `share` of every member's, of the requests the label
  filter keeps.
- `waits`: as the fleet's, of requests that started there.
- `run_phases`: as the fleet's, of runs admitted there.
- `series`: per point, `at`, `sampled_seconds`, `cpu_mean`, `outside_mean`,
  `load_per_cpu_mean`, `load_per_cpu_max`, `overloaded_seconds`,
  `elsecall_share`, `queued_max`, `busy_seconds`, `saturated_seconds`,
  `speed_min` and `speed_max`.

### Run phase boundaries

`elsecall explain RUN_ID` shows admission wait in `waited_ms` and a completed
workspace sync in `placed.sync.duration_ms` (`placed.sync_ms` in `elsecall runs`).
`run_phases` adds these caller observations:

- `execution_ms` spans local launch to the observed exit. For a remote run it
  spans sending the start request to receiving the valid exit and draining
  stdout and stderr. Data the command streams on stdout is part of execution.
- `result_return_ms` spans the end of remote execution to completing the
  declared-output exchange and applying the returned files. Runs without
  declared outputs and incomplete returns have no sample for this phase.
- `request_to_result_ms` measures the caller's elapsed time from asking for
  admission to the result. It includes work between the measured phases, such
  as attaching to the member. The report uses the measured elapsed time
  directly. A run without declared outputs reaches its result at the observed
  exit and stream drain. An incomplete return of declared outputs leaves the
  total unknown.
- `remote_failure_phase` uses the last confirmed boundary. Before confirmation
  of workspace sync, failures are attributed to `workspace_sync`, including
  attachment failures. After sync and before the caller confirms the exit and
  stream drain, they are attributed to `execution`. Output-return problems are
  attributed to `result_return` while the command's exit and warnings stand.

Local runs have no workspace-sync or result-return sample. Older records
contribute the admission wait and workspace sync measurements they have.
The existing `run_ms` in run records still measures how long the grant was held.

`accuracy` compares what was predicted for the member a request ran on with what
happened there. `wait`, `sync` and `run` each have `by_member` (every label) and
`by_label` (label and member) groups, sync groups also by the copy's `warmth`, and
`run` also `by_level`: placement's run estimates per member and the `level` of
history they came from (`label`, `converted`, `family`, `prior`).
`by_label` lists the 200 groups with the most samples; `by_label_omitted` counts
the rest.
Each group has its `estimator`, `samples`, `priors` (predictions that were the
prior), `predicted_median_seconds`, `actual_median_seconds`, `ratio_median`
(median of actual ÷ predicted over predictions above zero; above 1, estimates were
too low), `bias_seconds` (mean of actual − predicted) and
`mean_absolute_error_seconds`.
- **Estimators.** `placement` for placeable requests: the wait expected when the
  request arrived (the recorded decision's own wait, just before the start, is
  about zero), and the sync and run with their cold factor and slowdown. Records
  from before arrival estimates have no wait. `label_median` for other runs: the
  label's median run time behind the default hold limit.
- `run` counts completed runs; `wait` started requests; `sync` placed runs.
- `speed_conversion`: for each label with at least 3 completed runs on each of
  two members, other than runs into cold copies: `samples` and `median_seconds` on
  the faster and the slower member by measured speed, `observed_ratio` (median run
  on the slower ÷ on the faster), `measured_ratio` (their mean measured speeds,
  faster ÷ slower), `learned` (the ratio the master's runs of other labels teach,
  as placement learns it, with its `labels` and `scope`, `family` or `fleet`;
  absent when they teach none), `converted_by` and `converted_ratio` (the learned
  ratio, else the measured: what placement would convert this label's runs by had
  it not run on one of them), `error` (observed ÷ converted) and `measured_error`
  (observed ÷ measured). An error far from 1 misleads placement.
- `backtest`: today's run estimate for each completed run of the period (the
  latest 500; `limited` past them), made again from the runs requested before it
  on the master (`history_member`), whose records placement learns from, within
  the period and `[estimates]` `recency`, at most the latest 2,000 (so early runs
  of a period have less history than placement had): label, converted or family
  history, else the run prior at the member's mean measured speed, cold runs as
  placement estimates them, without contention. `baseline` is the same estimate
  from the label's own runs alone, converted by measured speed: placement before
  families and learned ratios. `all` and `by_level` (by the level today's estimate
  came from) each have `samples` and, for `estimate` and `baseline`, `priors`,
  `ratio_median` (actual ÷ predicted), `error_factor_median` (how many times off,
  either way; 1 is exact) and `mean_absolute_error_seconds`. The parameters are the
  reporting member's; on the master, placement's.

`leftovers` sums the processes placed commands left running after they exited
(see "Running on another member"), as the members that ran them report them, of
placed runs requested in the period whose leftovers have ended, the label and
member filters applied (`--member` keeps those it made or ran): `runs` that left
any, `capped`, those the cap stopped, and `cpu_seconds` they used after the
exits; and `by_label`, heaviest first, each with `label`, `runs`, `capped`,
`cpu_seconds` and `max_seconds`, the longest any of them ran. That work was not
admitted, so it loaded members outside admission's view.

`findings` lists at most 10 problems, most severe first, each with `kind`,
`severity` (`high`, `medium`, `low`), a `message`, the `member` or `label` it is
about, and the `metric` behind it with its `value` and `threshold`:

| Kind | Severity | When |
| --- | --- | --- |
| `incomplete` | high | A member's requests or load could not be read, more than 50,000 requests were made there, some it sent named a machine outside the fleet, or the fleet's members could not be listed. Whatever `--member` says. |
| `master_saturated` | high | The master was saturated by outside load 10% or more of the time. |
| `master_memory_pressure` | high | The master was under memory pressure at all. |
| `fastest_idle_while_queued` | high | The fastest member idled 300 s or more while others queued. |
| `overloaded_while_room` | medium, high from 30 min | A member was overloaded while another had room for 300 s or more of it (`members.overload.while_room`, the longest). The message gives the load, how much of it Elsecall admitted and the work that ran there, and what to do: bring outside work under `elsecall run --placeable`, make pinned labels placeable, or look at placement. |
| `overloaded` | medium | A member was overloaded for 30 min or more with no member having room that long. |
| `outside_pressure_blocked` | medium, high from 4 h | A member's `blocked` stretch lasted an hour or more. It names the leading outside process and what to do about it, from "Outside pressure". |
| `queued_on_closed_gate` | medium, high from 4 h | A member has `blocked_queues`: one finding per member, about the label that waited longest, counting the others. |
| `fleet_busy` | medium, high from 10% | 5% or more of decided interactive requests failed with `fleet_busy`. |
| `wait_estimate`, `sync_estimate`, `run_estimate` | medium, high from 2× | A group of at least 3 is off by 1.5× or more (median ratio; any amount when every prediction was zero) and its medians differ by 2 s or more. Wait and sync per member, run per label. |
| `work_while_saturated` | medium | 10% or more of a member's Elsecall work time ran while outside load saturated it. |
| `imbalance` | medium | 20% or more of periods were imbalanced. |
| `outside_process_spinning` | medium, high from 24 h | An outside process spun on a member (`members.outside_warnings`, `hours` against the 6 h it takes to warn). The message names it, its owner and who can restart it. |
| `outside_process_growing` | medium, high from 24 h or when oversized | An outside process's memory grew steadily for 6 h, or it held a quarter of the member's memory for an hour (threshold 1 h). |
| `outside_process_old_copies` | medium | Several copies of one process, each up for a day or more, together held 15% of the member's memory for an hour (threshold 1 h). |
| `heavy_leftovers` | medium, high when both | A label's leftovers used 300 s of CPU time or more after their commands exited, or the cap stopped at least 2 runs' leftovers and 10% or more of them. |
| `speed_drift` | low | A member's measured speed drifted 15% or more. |
| `speed_conversion` | low | The ratio placement would convert a label's run times between two members by (learned, else measured) is off by 1.2× or more, and that misses the slower member's median by 2 s or more. |

A report reads at most 50,000 requests per member. Members answer reports only to
enrolled members, as they answer status; answers carry labels, member names,
times, outcomes, estimates, leftovers' times and the names and usage of the
outside processes that held a member's gate closed or that it warned about,
never paths, the processes of requests, arguments or environment values. Another
member's answer is checked like any untrusted input: run IDs, failure codes and
names must be well formed, only this member's own requests may name a machine
outside the fleet, and a member reports only leftovers it ran itself. A member
asked about a period that ends after its own clock's now answers up to its now.
Members on earlier versions answer neither report route. A member answers `POST
/peer/v1/report/outside` with at most the 200 longest blocked episodes of the
period, each naming at most 5 processes by names of at most 64 characters, and
the 200 latest early warnings; the member that reports holds another member's
answer to the same bounds, and keeps only warnings with such names, finite
measures and times in order that end by the period's end, give or take a
minute of clock difference.

## Scheduling scorecard

`elsecall scorecard [--since DURATION|TIME] [--until TIME] [--trace FILE]
[--save-baseline [PATH] | --baseline PATH | --no-compare]` says whether scheduling
kept machines from overload and spread work well over a period, and compares that
with a saved baseline. It gathers the same history as `elsecall trace export`, or
reads an exported trace with `--trace` without contacting any service.

- **Window.** `--since` as for reports (with `--trace`, counted back from the
  trace's end). Without it: from when every member began running a build whose
  admission settings include `reopen_after`, to now; before any member does, the
  last 7 days (a whole `--trace` file). `window.rule` says which applied
  (`since`, `deployment`, `last_seven_days`, `trace_span`), and `window.pending`
  names members still on older settings.
- **Baseline.** `--save-baseline` writes the scorecard to
  `scorecard-baseline.json` in Elsecall's data directory (or PATH), owner-only.
  Later runs compare with it automatically; `--baseline PATH` names another file
  and `--no-compare` skips the comparison.
- **Output.** `fleet` and `per_member` map metric keys to `{title, better,
  unit, value, detail}`; `better` is `lower`, `higher` or `context`. With a
  baseline, `comparison.metrics` gives each metric's `baseline`, `current`,
  `change` and `verdict`: `better`, `worse`, `unchanged` (under 10% relative
  change, or below the unit's floor such as half a percentage point),
  `not_comparable` (no data on one side) or `context`. `summary` is plain
  sentences: the fleet's metrics, then any member's metric that got worse.

Metrics, per member and for the fleet (counts summed, not shares averaged). Busy
minutes are minutes in which Elsecall held capacity, so less work never reads as
improvement:

| Key | Lower is better unless noted |
| --- | --- |
| `overload_share_of_busy` | Busy minutes with at least 2.5 threads running or waiting per CPU at 90% CPU or more. `detail` counts those at full grants and overloaded minutes without Elsecall work. |
| `memory_pressure_share_of_busy` | Busy minutes with memory pressure. `memory_pressure_outside_minutes` (context) counts pressure without Elsecall work. |
| `flap_admissions_per_1000_starts` | Admissions in an open minute with the gate closed in one of the 2 minutes before and one of the 3 after. |
| `slowdown_median`, `slowdown_p90` | Runs of 10 s or more against the median of calm runs (no overloaded or pressure minute) of the same label on the same member, with at least 3 calm runs. |
| `contended_run_share` | Runs of 10 s or more overloaded or under pressure for a quarter of their minutes. |
| `interactive_wait_p50_seconds`, `_p90_`, `_p99_` | Admission wait of interactive, non-nested requests that started. |
| `fleet_busy_per_1000_requests` | Fleet only. |
| `over_grant_run_share`, `excess_core_hours_per_100_granted` | Runs of 5 s or more keeping more than 1.5× their size busy, and the core-hours used beyond grants per 100 granted. |
| `idle_while_queued_share` | Fleet only: minutes with interactive work queued on one member while another held nothing with its gate open, of minutes with interactive work queued. |
| `low_memory_share_of_busy` | Busy minutes whose least available memory was under 10% of the total, from members that record it. |
| `peak_memory_median_bytes`, `settling_seconds_per_demand_hour`, `runs`, `leases`, `requests`, `granted_core_hours`, `busy_minutes` | Context. |

## Running on another member

`elsecall run --member NAME [options] -- COMMAND` runs a command on another member,
in that member's **copy** of the git working tree containing your working directory,
starting at the same relative directory. Callers keep their pipes and redirects:
stdin, separate stdout and stderr (in order when both go to one place), the exit
code, forwarded signals, the 125 envelope and the status file all behave as for a
local run.

- **Who places.** Only the master places work. On any other member, and for a
  request made from inside a local lease or run, the command runs on the calling
  member and its record says why. An unknown member is `member_unavailable`.
- **Outside a git working tree.** On the master, a request made outside one still
  runs on the required member, not on the master in its place. It runs in the member
  account's **home directory**, with no copy: nothing is synced, no outputs come back
  and no consistency warnings are checked. Input, output, signals, the exit code, the 125 envelope and the status file
  pass through as for any placed run. The command gets `ELSECALL_RUN_ID`,
  `ELSECALL_MEMBER`, `ELSECALL_ADMISSION` and `ELSECALL_CALLER_MEMBER`, but no
  `ELSECALL_CALLER_WORKSPACE` or `ELSECALL_WORKSPACE_COPY`, and mise's trusted paths
  stay as the member has them. Runs in the home directory never wait for each other.
  Both records say `"location": "home"`. This is how the master runs a command on a
  chosen member, such as `elsecall run --member mac-mini -- sw_vers`. Placeable work
  outside a working tree still runs on the calling member, as below.
- **Waiting.** The request waits on the master, which offers it to the member until
  the member admits it or the hold limit passes. A member admits placed work at once
  or refuses it: without room, while its own requests wait, or while another run
  uses the same copy. The hold limit covers everything up to the start, workspace
  sync included; when it passes, the run fails with `fleet_busy` and the member's
  busy report. A size the member can never admit is `request_too_large`.
- **The copy.** Every run first makes the copy match your working tree: the same
  HEAD, branch and upstream, the same staged state, your modified, deleted and
  untracked files, and commits that exist only here. No commit or push is needed.
  Ignored files are never copied, and the copy's ignored build state is never
  touched, so builds stay incremental. History moves as git packs, once per
  repository; file content moves by digest, and content the member already has
  (renamed files, committed files) never moves. A warm, unchanged tree sends a few
  bytes. What a run changes in the copy is put back by the next run; nothing comes
  back except declared outputs. Copies are owner-only (mode 0700). Submodules are
  not copied: their directories are empty in the copy.
- **Refs in the copy.** Besides HEAD and its branch, the copy carries, under your
  names and at your commits as of the sync:
  - the upstream of HEAD, such as `origin/feature`;
  - each remote's default branch: `origin/HEAD` and the branch it points to, such
    as `origin/main`, as `git remote set-head` or a clone set them;
  - refs `workloads.toml` declares under `[workspace] refs`, such as release
    branches or tags.

  So `git merge-base HEAD origin/main`, `rev-parse origin/HEAD`,
  `rev-list --count HEAD..origin/main` and `log` give the same answers as here, and
  they follow your tracking refs on every run. Other remote branches, tags and
  stashes are not carried: each carried ref brings its history once. A remote's
  URL never reaches the copy, so `git fetch` and `git push` there fail; fetch here
  and run again. A remote without `refs/remotes/<remote>/HEAD` here has none in the
  copy either.
- **Where copies live.** Each member's `[workspace] location` decides: `mapped`
  (default) puts copies under the member's workspace root, at a place derived from
  the calling member and the caller's path; `same-path` puts them at the caller's
  own path, for members whose account can own it. A same-path location that holds
  anything but this workspace's copy is refused, untouched.
- **Environment.** The command gets the variables `workloads.toml` forwards, the
  member's own identity variables (`HOME`, `USER`, `LOGNAME`, `PATH`, `TMPDIR`,
  `SHELL`, `PWD` and the like, even when forwarded), and `ELSECALL_RUN_ID`,
  `ELSECALL_MEMBER`, `ELSECALL_ADMISSION` (`granted`), `ELSECALL_CALLER_MEMBER`,
  `ELSECALL_CALLER_WORKSPACE` and `ELSECALL_WORKSPACE_COPY`. Callers' `ELSECALL_*`
  variables are never forwarded. Absolute paths it prints name the copy; use the last two
  to translate. Values are never logged or stored. `MISE_TRUSTED_CONFIG_PATHS` gets the
  copy appended, after the member's or forwarded paths, so mise reads the copy's
  `mise.toml` (its environment, wrappers and pinned tools, which mise can install on
  first use) instead of refusing it with a trust prompt nobody can answer. The command
  already runs the caller's code there, so this grants the caller nothing it lacks. A
  copy whose path holds `:`, mise's separator, is not added, and a `mise.toml` in a
  directory above the copy stays untrusted.
- **Outputs.** Paths declared in `workloads.toml` come back after any exit code, and
  only what the run changed in them: the files it created or changed are written,
  each atomically, and the paths it removed are removed. Everything else in your
  copy of an output stays as it is, so work writing there meanwhile, such as a
  local run in the same checkout, is never disturbed, and files the member's copy
  kept from earlier runs come back only when this run changed them. Links are
  neither followed nor returned on either side.
  - A file that changed on your side after the run was placed is neither
    replaced nor removed, with a warning. A directory the run removed goes only
    once it is empty, and never one made on your side meanwhile. An output the run
    removed whole is removed the same way, with a warning if it stays.
  - A file whose place holds a directory on your side, or a directory whose place
    holds a file, does not come back, and yours stays.
  - What comes back is a snapshot taken the moment the command exits (APFS clones,
    or copies), so a background process the command left behind cannot delete or
    change an output before it is sent.
  - Return is best effort: a path that vanished while the snapshot was taken, is
    unreadable, lies behind a link, is too large or fails in transfer is left out,
    and everything else still comes back. Yours stays as it was.
  - Each path left out is named with its cause as a warning in the status file and
    in both members' records (`elsecall explain <run_id>`), never in the command's
    output. The exit code is the command's.
- **Processes left running.** Processes the command leaves in its process group
  when it exits, such as a detached telemetry upload after tests, keep running on
  the member, as they would after a local run:
  - You get the exit code and outputs at once, as before; the run's capacity is
    released when it ends. Their output, if they keep the command's stdout or
    stderr open, is read and dropped once the command's own output has drained
    (one quiet second), so they never fail writing it.
  - They are not admitted work: the member's load sampling sees them as outside
    load, which holds back new work while it saturates the member.
  - They are stopped (SIGTERM, then SIGKILL 5 s later) at the cap, 10 minutes
    after the exit by default (`[placed_runs] leftovers_cap`), whether or not you
    are still connected.
  - The next run of the same copy waits up to 10 s for them to end, then stops
    them, before it syncs: a run always starts in a copy that matches yours, with
    nothing still writing in it. Housekeeping leaves the copy alone while they run.
  - The member's record keeps them as `placed.leftovers`: `state` (`running`, then
    `ended`), `since` (the exit), `cap_ms`, `duration_ms` (exit to the last of them
    ending), `cpu_ms` (CPU time they used after the exit, sampled every half
    second) and `ending.by`: `finished`, `capped`, `next_run` (with its `run_id`) or
    `service_restarted`. The next run's record has `placed.leftovers_wait_ms`.
    `elsecall report` names labels that leave heavy work (`heavy_leftovers`).
  - A service that stops does not stop them; its next start does, as it stops
    placed commands. A process that starts its own session or process group
    escapes all of this, as it would locally.
- **Lost connection.** Both sides send a heartbeat every second; ten seconds of
  silence, or the connection closing, fails the run with `connection_lost`, and the
  member stops the command and everything in its process group at once. A member
  whose service restarts stops the commands it was running for others, and the
  processes earlier commands left running. Nothing comes back after a lost
  connection. A connection lost after the command exited keeps its exit code, with
  a warning that outputs were not returned; what the command left running keeps
  running up to the cap. Ctrl-Z stops only the caller, which then goes silent.
- **Synced configuration first.** Before the run starts there, the master brings the
  member up to date with every synced path (see "Configuration sync"): it checks the
  generation the member holds and pushes only if it differs, so a current member
  costs one request. The time counts toward the hold limit. If the sync fails on a
  member you required with `--member`, the run fails with `config_sync_failed` and
  the command does not run; placeable work is placed again without that member (see
  "Placement"). A member that cannot be reached is `member_unavailable`, as
  before. Runs on the calling member sync nothing. A slow sync to one member never
  holds up syncs to, or runs placed on, another.
- **Consistency warnings.** Toolchains and configuration locations that
  `workloads.toml` declares are fingerprinted on both members under a salt chosen for
  the run; the member returns its fingerprints and the caller compares. A mismatch is
  a warning, the run proceeds. Warnings appear in the status file (`data.warnings`),
  in both members' records and in `elsecall fleet` (`latest_placed_run`), never in the
  command's output. A `~/` location that is a synced path or lies inside one is not
  compared: the member was just brought up to date with it, so it is current by
  construction, and any difference is the member's own override. A location reached
  through a link, a special file or a `.git` directory inside the synced path,
  which sync does not carry, or one that contains a synced path, is still compared.
- **Records.** Both members record the run under the same run ID; `explain` shows
  `placed` with how far it got, the sync's time and size, and the copy.
  `placed.sync.refs` lists the refs the copy carries; on the caller,
  `refs_only_commits` counts the commits sent only because a carried ref needs
  them, when there were any. On the master, `config_sync` shows the configuration
  sync before the run: `member`, `duration_ms`, `outcome` (`current`, `pushed`,
  `nothing_synced` or `failed` with its `cause`), the `generation` and synced
  `paths`, and for a push, per path, the number of `files` it changed and their
  `bytes`; never values. `runs` lists its time as `placed.config_sync_ms`.
  `fallbacks` lists syncs that failed on members placement chose before (see
  "Placement").

Signals go to the command's process group on the member, as a terminal's Ctrl-C
does; the command sees pipes, not a terminal.

## Workload configuration

Personal workload settings live at
`~/Library/Application Support/Elsecall/workloads.toml`. Every repository and
non-repository command uses this file; repository configuration files are never
read. A missing file uses built-in defaults, including learned sizes. The caller
selects the policy, including when work runs on another fleet member. Service
settings and fleet membership remain in their existing files; managed service
configuration does not replace this personal file.

The top-level settings below apply everywhere. Optional directory entries replace
these defaults **in full**, including environment forwarding, returned outputs
and labels. The most specific entry wins. Entries apply to subdirectories but do
not cross into nested Git working trees. Use canonical absolute directory paths:

```toml
[directories."/Users/me/Developer/acme".outputs]
paths = ["build/reports"]
[directories."/Users/me/Developer/acme".environment]
names = ["CI"]
```

Unknown keys or invalid values in any entry fail new runs and lease acquisitions with
`invalid_request`; diagnostics omit configuration values. Edits apply to the next
command without restarting the service. The file is limited to 1 MiB and 128 directory
entries. Each run retains its selected settings
through admission, remote execution and output return.

A complete default policy:

```toml
[outputs]
# Produced paths a placed run brings back; relative, inside the working tree.
paths = ["build/reports", "build/logs/test.log"]

[workspace]
# Refs a placed run's copy carries besides the upstream and remotes' default
# branches: full names under refs/remotes/ or refs/tags/; * matches within one
# name component, and a name without * also matches every ref under it.
refs = ["refs/remotes/origin/release/*", "refs/tags/v*"]

[environment]
# Variables placed work receives from the caller, by name and by prefix.
names = ["CI", "BUILD_NUMBER"]
prefixes = ["APP_"]

[consistency]
# Configuration files or directories compared across members: absolute or ~/.
configuration = ["~/.gradle/gradle.properties"]
[consistency.toolchains]
# Commands whose output identifies a toolchain, compared across members.
xcode = ["xcodebuild", "-version"]

[admission]
# When the local service cannot be reached: "fail" (default) or "run" unmanaged.
when_unavailable = "run"

# Label rules, in order: the first whose match fits the request's --label applies.
[[labels]]
match = "test *"          # glob: * any text, ? one character
size = 4                  # weighted cores
hold_limit = "5m"         # interactive (implied by hold_limit, or urgency = "interactive")
placement = "placeable"   # or "pinned" (the default)
[[labels]]
match = "warm *"
size = 4
urgency = "deferrable"    # needs deadline and at_deadline
deadline = "30m"          # a duration after the request, at most 7 days
at_deadline = "start"     # or "skip"
```

**Label rules.** A rule may set `size`, `urgency`, `hold_limit` (interactive only),
`deadline` and `at_deadline` (deferrable only, both required) and `placement`.
Rules apply to `run` and `lease acquire`;
a lease is always pinned, so `placement` does not apply to it. A request without
`--label` matches no rule. `elsecall explain RUN_ID` shows the applied rule and
where each property came from, as `settings`:

```json
"settings":{"rule":{"number":1,"match":"test *"},"size":"rule","urgency":"rule","hold_limit":"environment","placement":"cli"}
```

Each source is `cli`, `environment`, `rule` or `default`. At most 64 rules;
`pattern` is accepted as the earlier name of `match`.

**Workspace refs.** At most 32 patterns, matched as `git for-each-ref` matches
them. A copy carries at most 256 refs, defaults included; a run whose patterns
match more fails with `invalid_request` before it starts, saying to narrow them.
Declare only refs your scripts compare against: each needs its history on the
member, sent once.

A rule also names a **family**: the labels it matches, by its `match` pattern.
Placement estimates a label with too few runs of its own from its family's (see
"Placement"), so one rule per kind of work, such as `acme test *` and
`acme build *`, gives every new label a sensible estimate from its first
run. Families are keyed by the pattern, as labels are by their text, so the
same pattern in two repositories is one family.

Keep secret files ignored by git: ignored files are never copied. Do not forward
secrets you do not want on the member, and do not pass machine-local identifiers
such as simulator IDs to placed work unless you mean to bind it to that member.

### Migrating existing project settings safely

Before installing the new version, use its executable to import every repository
whose old policy you want to retain (repeat for each local working tree):

```sh
./target/release/elsecall config migrate /Users/me/Developer/acme /Users/me/Developer/other
```

Each directory's `.elsecall.toml` is copied into its own directory entry in global
`workloads.toml`. All fields and label order are retained, together with existing
global comments. Source files
are left intact so older builds can still use them. Repeating the same import is
a no-op; different settings for an existing directory fail with
`configuration_conflict` without changing the global file. A batch validates all
sources before replacing configuration. Existing global settings are backed up to an
owner-only `workloads-before-migration-*.toml` file; the result names that backup.
No configuration values appear in command output. Backups are retained for manual
recovery even after uninstall; remove them explicitly when no longer needed.

New versions ignore `.elsecall.toml`, so import all required working trees before
switching CLI versions. Remove the legacy files only when downgrades are no longer
needed. Directory entries are optional: move shared rules to the top level if you
want the same policy for all work. The new file is separate from `config.toml` so
older services can still start during rollback. Run history, learned estimates,
fleet identity and active grants are not changed by migration. Use the existing
fleet upgrade flow, which waits for work a restart would cut short; a timed-out
upgrade is deferred.

## Agent skill

Agents are Elsecall's main users, so the binary carries their guide. `elsecall
skill show` prints it as text and `elsecall skill show NAME` prints one of the
topics it names; both describe this build's commands. The sources are in
[skill/elsecall/](../skill/elsecall/).

`elsecall install` sets the skill up for the coding agents it finds, and
`elsecall skill setup` does it on demand: Claude Code reads it from
`~/.claude/skills/elsecall`, Codex and OpenCode from `~/.agents/skills/elsecall`.
`--agent claude|codex|opencode` (repeatable) picks agents instead of finding them
by their settings folders. What `setup` writes is a stub `SKILL.md` that tells the
agent to run `elsecall skill show`, so the guide an agent reads always matches the
installed build. Its frontmatter carries `elsecall-stub: "N"`, a version raised
whenever the stub's own text changes, and an upgrade needs no command: when the
service starts on a new build, it brings stubs an older build wrote up to date.
It installs nothing where there was none, and never replaces a newer stub or a
copy `skill install` exported. New agent sessions load the skill; sessions running
at the time don't.

`elsecall skill status` reports each agent's skill as `missing` (also a folder
holding only hidden files), `current`, `outdated`, `exported` (a whole copy from
`skill install`), `foreign` (a skill named `elsecall` that Elsecall did not
write), `linked` (the folder or its `SKILL.md` is a link to somewhere else) or
`unreadable`. `setup` and `remove` report each agent's `result`: `installed`,
`updated`, `unchanged`, `removed`, `conflict` or `failed`; one agent's failure
does not stop the others. `setup` replaces a foreign `SKILL.md` only with
`--force` and never writes through a link; when it leaves a conflict or a failure
it exits 1, with a `hint` for a conflict. With no agent found and none named it
fails with `no_agents_found`. `setup` and `remove` take `--dry-run`, which writes
nothing. `remove` deletes only what Elsecall wrote (its `SKILL.md`, an exported
copy's references, and `.DS_Store`), keeping any other file in the folder, and
`uninstall` does the same, also for the default copy below. `elsecall doctor`
warns, under `agent_skill`, of an agent found without a current skill, with the
fix for its state. For any other agent, `elsecall skill install [--dir PATH]`
writes the whole skill folder (by default under
`~/Library/Application Support/Elsecall/skill`) and prints its absolute path; that
copy does not update itself, so run it again after upgrading.

## Integrating a consumer

The guide to adopting Elsecall in a repository ships with the binary, so an agent
always reads the one that matches the installed version:

```sh
elsecall skill show integrate
```

It covers the two-line guard, entry lines that admit a whole script, per-command
prefixes and leases, failure lines, environment controls, precedence, run IDs, and
the outputs a placed run brings back. Its source is
[skill/elsecall/references/integrate.md](../skill/elsecall/references/integrate.md).
Installing Elsecall makes it known to the coding agents on this machine (see
"Agent skill").

## Service configuration

To tune the fleet from one place, opt into [fleet service configuration](service-config-sync-slice.md):
edit the master's `fleet-config.toml`, review `elsecall sync service`, then confirm
its plan. Shared defaults and roster-name sections replace hand-edited settings;
existing `config.toml` files stay intact. Later `sync push` delivers validated
generations, and each service restarts automatically between work, including
supervised leftover processes. `fleet` and `doctor` show receipt, active generation,
current state and rejections. Bootstrap identity and trust remain local.

The following local-file instructions apply before opting in. Managed documents
use these same settings under `defaults` or `members.<roster-name>`; capacity,
workspace and placed executable paths must be per member.

The operator may create `config.toml` in the state directory
(`~/Library/Application Support/Elsecall/`). Every setting is optional; a missing
file means defaults. Unknown keys and invalid values stop the service with
`invalid_configuration` in its log, so a typo never silently drops a setting.
Run `elsecall service restart` after changing it.

Logs and backups have local limits:

```toml
[logs]
# 10 MiB per file by default. Sizes accept B, KB, MB, GB (decimal).
# Range: 1024 B through 1 GiB. The full current line is always preserved.
max_size = "10485760B"
# Archives in addition to service.log; range 1–100, default 5.
keep = 5

[retention]
# Oldest sync backups expire across all filenames, including removed paths.
# Range 1–10000, default 1000; the existing cap of 20 per file also applies.
sync_backups = 1000
```

Five 10 MiB archives plus the current file use about 60 MiB: enough lifecycle
and failure context for diagnosis without accumulating build output. Elsecall
owns log writes, reopens the current pathname under a shared lock, and rotates
before each complete record; the upgrade helper uses the same writer. launchd
stdout/stderr go to `/dev/null`, so inherited descriptors never pin an archive.
An individual record larger than the limit stays intact in one file and rotates
on the next record. See [State retention](state-retention.md) for the full
storage audit and warning thresholds.

```toml
[capacity]
# Weighted cores kept free of Elsecall work so this machine stays responsive.
# Default 0. Decimals are allowed, up to thousandths of a core.
reserved_cores = 2
```

Further settings for work other members place here:

```toml
[workspace]
# mapped (default): copies under root; same-path: copies at the caller's own path.
location = "mapped"
# Where mapped copies and each caller repository's history live.
# Default ~/.elsecall/workspaces.
root = "/Users/devbox/.elsecall/workspaces"
# Repositories on this machine that may already hold callers' history, such as
# this account's own clones of the same projects. Default none. A first sync then
# fetches history from them instead of receiving it, and the caller sends only
# what they lack: local-only commits and the working tree's changes.
object_sources = ["/Users/devbox/Developer/acme-ios"]

[placed_runs]
# PATH for placed commands; by default the service's own (launchd's minimal PATH).
path = "/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin"
# How long processes a placed command leaves running may run after it exits,
# from "0s" (stopped at once) to "24h". Default "10m".
leftovers_cap = "10m"
```

Copies are kept between runs, and housekeeping removes them (see "Housekeeping of
copies"); their sizes are also in each run's record (`placed.sync.copy_content_bytes`).

```toml
[housekeeping]
# How often a pass runs, as deferrable work; a pass that cannot start within this
# is skipped ("skip") or started ahead of interactive work ("start").
interval = "1h"
at_deadline = "skip"
# Copies not used for this long are removed.
idle_after = "14d"
# Remove copies whose workspace the calling member deleted.
remove_deleted_workspaces = true
# Free space below the larger of these is disk pressure.
min_free_percent = 10
min_free = "50GB"
# Roll up an object store's small packs once it has this many; 0 never does.
compact_store_packs = 20
```

Object sources are only read, and any repository of the project will do, however
stale. Elsecall asks one for a commit the caller names: HEAD, its upstream or one
of HEAD's ancestors. It packs that commit's history from the source, which fails
unless the whole history is there. A source is trusted like the member's own object
store, so its objects are not hashed again. One that is missing, shallow, partial or
unrelated is passed over. Each record says
whether history came from a source (`placed.sync.history_from_source`) and how long
each phase of the sync took (`placed.sync.phases_ms`).

Placement, the load gate and learned estimates use these values; each defaults to
the value shown. On a fleet, the **master's** `[placement]` and `[estimates]`
govern placement; each member's own `[admission]` gates its own admission, and its
own `[estimates]` learn the sizes of work requested there. Every decision records
the values it used (`decision.parameters` in `explain`). "Tuning scheduling" says how
to choose them.

```toml
[placement]
# Another member must complete earlier than the calling member by this share of the
# caller's expected completion, and by at least the floor, to take its work. Waiting
# work moves by the same margin.
keep_local_margin = 0.1             # 0 to 1
keep_local_margin_floor = "2s"      # up to 10m
# The most it has to be earlier by, however long the work. "0s" sets no limit.
keep_local_margin_max = "15s"       # up to 1h
# How much a member short of headroom weighs against placing work on it: with no
# idle cores its completion counts 1 + strain_weight times, and as much again with
# no memory left. 0 weighs nothing.
strain_weight = 1.0                 # 0 to 10
# The share of a member's weighted cores, and of its memory, that placement tries
# to leave free. 0 leaves that one out.
cpu_headroom = 0.5                  # 0 to 1
memory_headroom = 0.3               # 0 to 1
# The run time of a label without history, as work at speed 1.
run_prior = "60s"                   # 1s to 24h
# Sync priors by the member's copy: warm, first with the repository's history
# there, first without it.
sync_prior_warm = "3s"              # each up to 24h
sync_prior_cold_with_history = "30s"
sync_prior_cold = "120s"
# How much longer a run into a cold copy takes when no cold run was learned.
cold_run_factor = 3.0               # 1 to 100
# How long queued work without an expected time holds its cores, and running work
# without one at first.
unknown_remaining = "60s"           # 1s to 24h
# Running work without an expected time is assumed to run this share of the time
# it has already run, once that is longer than unknown_remaining. 0 keeps
# unknown_remaining fixed.
unknown_remaining_per_elapsed = 0.5 # 0 to 10
# The most a run is assumed to slow down when contended.
maximum_slowdown = 4.0              # 1 to 100
# How often waiting placeable requests are quoted and scored again.
reconsider_every = "1s"             # 250ms to 1m
# A member's lost runs count against at least this much placed work there.
minimum_loss_exposure = "1h"        # 1m to 7d

[admission]
# Outside CPU utilization, averaged over 3 s, at which nothing new starts.
saturated_utilization = 0.9         # above 0, up to 1
# One-minute load average per logical CPU at which a machine whose CPUs are 90%
# busy counts as overloaded and starts nothing new, whoever's threads wait.
overloaded_load_per_cpu = 5.0       # 1 to 100
# The memory pressure from which nothing new starts: "warning" or "critical".
memory_pressure = "warning"
# How long a closed gate must see a calm machine before it reopens. "0s" reopens
# at the first open sample.
reopen_after = "30s"                # up to 10m
# The longest the wait grows to while the gate keeps closing again soon after
# reopening.
reopen_after_max = "8m"             # up to 1h
# For this long after reopening, local work starts one request per ramp_interval.
ramp_for = "1m"                     # up to 10m, "0s" for no ramp
ramp_interval = "10s"               # 1s to 5m
# Whether work waits until its expected peak memory fits.
memory_admission = true
# The share of memory kept free beyond running work's charges.
memory_reserve = 0.05               # 0 to 0.5

[estimates]
# Only runs and syncs requested this recently count, at most the latest `window`
# of each kind.
recency = "14d"                     # 1h to 30d
window = 20                         # 1 to 100
# Samples needed before a run time or size, a warm sync of the same workspace, a
# warm sync of any workspace to the member, or a first sync of the repository is
# learned.
minimum_runs = 3                    # each 1 to window
minimum_workspace_syncs = 2
minimum_member_syncs = 3
minimum_repository_syncs = 1
# Runs of a label's family needed before they stand in for the label.
minimum_family_runs = 3             # 1 to window
# Labels two members must both have run (minimum_runs each) before the ratio of
# their run times converts runs between them instead of their measured speeds.
minimum_ratio_labels = 1            # 1 to 100
# Runs shorter than this are mostly start-up: families and speed ratios leave
# them out.
short_run = "1s"                    # up to 10m
# How far back placed runs that lost their connection, and the placed work beside
# them, count against their member. "0s" counts none.
loss_window = "24h"                 # up to 30d
# Whether a label's learned size raises a smaller declared size (never lowers it).
raise_declared = true
```

A member's **capacity** is its logical CPUs weighted by core type (a performance
core counts 1, an efficiency core 0.5) minus `reserved_cores`. A Mac with 10
performance and 4 efficiency cores has 12 weighted cores, so a reserve of 2 leaves
a capacity of 10.

## Tuning scheduling

The tuning loop takes minutes: rehearse to certify the simulator, search offline,
A/B rehearse the proposal, let the operator apply it, then monitor recorded-day
drift automatically. Choose a representative arrival window that fits the bound: at
compression six, one hour becomes ten minutes. Broader retained traces can still
be searched offline.

```sh
elsecall trace export --since 1h --output workload.json
elsecall tune preflight --trace workload.json --placement current --rules "$HOME/Library/Application Support/Elsecall/workloads.toml"
elsecall rehearse --trace workload.json --placement current --rules "$HOME/Library/Application Support/Elsecall/workloads.toml" --compress 6 --limit 15m --seed 42
elsecall tune --trace workload.json --placement current --rules "$HOME/Library/Application Support/Elsecall/workloads.toml" --budget 64 --seed 42 > proposal.json
elsecall rehearse --trace workload.json --placement current --rules "$HOME/Library/Application Support/Elsecall/workloads.toml" --compare proposal.json --seed 42
# The operator reviews and applies winning service/consumer settings.
elsecall report --since 7d
```

For tuning workloads, `--placement current --rules PATH` reads the placement
component of the personal policy selected for the current directory and applies
it to replayed labels, so older pinned builds/tests can exercise remote placement.
It never changes the personal configuration file, measured work, sizes or urgency.
Leases remain pinned. All four commands support this mode;
`historical` remains the default for fidelity against history. Mode, the selected
policy's digest and placement counts are reported. Selecting different directory
policies changes the digest without exposing directory paths.
Current-mode counterfactuals cannot certify historical fidelity.

Internal drift and housekeeping work defer during rehearsals, then resume with
their deadline clocks extended by the pause duration. Internal records are marked
by service ownership and never trigger the production-arrival safety guard.

A complete rehearsal passing the existing fidelity tolerances issues a simulator
certificate, valid for seven days and the same build. Stopped/incomplete rehearsals
issue none. A complete recorded day plus held-out evaluation remains optional
stronger evidence. Missing constraint evidence stays explicit even when the
simulator is trusted.

`tune` prints baseline/best metrics, uncertainty envelopes, alternatives,
sensitivity and proposed service/workload changes. It never applies them. Workload
rule proposals use `workload_rules_toml`; `consumer_elsecall_toml` remains an alias
for readers of older proposal documents. The
default budget is 64 unique simulations; `--space space.json` supplies a bounded
custom grid. `--compare` runs the same frozen trace and seed twice, temporarily
leases proposed scheduling settings through fleet sync for B, and restores the
originals on every exit path. Proposed label sizes affect synthetic requests only.
Consumer-only proposals apply no settings lease and leave the sync generation
unchanged. A service-settings lease preserves the exact original document bytes;
removing it restores the same `service.fingerprint`. Sync generations may advance
on application and removal and are not restoration identities.
`sync status` and `fleet` also expose each member's
`service.effective_fingerprint`, covering its active parsed scheduling settings,
weighted cores, capacity and reserve. Compare each member with its own pre-run
fingerprints: the document fingerprint checks byte identity; the effective
fingerprint checks active behavior. `--compare` reports per-member
`effective_fingerprints.before` and `.after`, requires equality, and fails with
`settings_restored=false` and an explicit error if restoration cannot be verified.
After controller loss, wait for lease expiry and idle service activation, then
check the effective fingerprint, `pending=false` and `rejection=null`. The expired
overlay may remain in the document until the next ordinary sync scan.
Its observed metrics are side by side; a measured objective improvement must exceed
the fixed 5% noise band without new refusals or known hard violations. One pair
does not estimate statistical confidence. The operator applies winning settings.

Every member checks newly completed recorded days as deferrable work and retains
results in `report.tuning_evidence`. Incomplete inputs are `not_checkable`. Failed
fidelity creates a high-severity `simulator_drift` finding and revokes trust until
a new rehearsal passes. See [the harness contract](tuning-harness.md).


### Fleet simulation

`elsecall simulate --trace workload.json --seed 0` runs the real admission,
placement, estimates and learning services against virtual machines, processes,
member communication and time. It does not contact or change an installed service.
The JSON response contains the charged time-to-result objective, admitted latency
distribution, run/lease counts, reserve and declared-capacity violations,
`fleet_busy` numerator/denominator, other refusals, slowdown, strongest-eligible
member usage, per-member minute timelines and per-request outcomes. Lower and
upper demand/background/contention envelopes accompany the point result. Result
return is modelled as zero. A fixed trace, candidate and seed produce identical
output; the current model uses deterministic envelopes rather than random draws.

```sh
elsecall trace export --since 7d --output workload.json
elsecall simulate --trace workload.json --seed 0
elsecall simulate --trace workload.json --set keep_local_margin=0.2 \
  --set 'label.acme test *.size=1.5' --set member.devbox.reserved_cores=2
elsecall simulate --trace workload.json --fidelity
elsecall simulate --trace workload.json --fidelity --day 2026-11-03
```

`--set` accepts the service's placement, admission and estimate parameters,
`member.NAME.reserved_cores`, `label.PATTERN.size` (first matching rule wins), and
`hold_limit` for interactive requests. A reserve candidate requires recorded
settings and may not reduce their approved floor. Repeated keys are rejected.
Execution work and physical fallback priors remain frozen when estimate settings
change. `--day` evaluates one UTC day while earlier trace arrivals rebuild causal
history. Without a day, `--fidelity` chooses the busiest finished UTC day before
checking coverage, and rejects `--set`.

Fidelity publishes each fixed contract comparison, counts, outliers and queue
timelines. Missing evidence produces `blocked_by_missing_evidence`; a computed
metric can still fail underneath that status. Older installed services without
the trace routes must be upgraded in a separate release verification session
before a fleet export can be collected. Historical settings, workspace identity,
pre-window estimator state and incomplete load cannot be replaced with current
configuration. Grant-derived outside CPU and observational contention also leave
constraint certification uncertain. Read `metrics.status`, `missing_evidence`,
`metrics.uncertain_constraints` and [the harness contract](tuning-harness.md) before
interpreting a score; tuning remains untrusted until its fidelity gate passes.

The [tuning harness contract](tuning-harness.md) defines H1 trace export, H2 recorded-day fidelity, H3 settings proposals and H4 fleet validation. `elsecall trace export --since 7d --output workload.json` writes a new private trace from member histories, with demand sensitivity bands and observational contention curves. Read `limits` and member errors before using it. `--local-history --member <name>` reads only local SQLite history without contacting or changing a service. `report` also exposes `demand` and an `effective_demand` finding when at least five fitted runs and the full sensitivity band disagree with declared size by the [documented thresholds](tuning-harness.md#effective-demand-and-uncertainty).

### Controlled fleet rehearsal

`elsecall rehearse --trace workload.json --compress 6 --limit 15m --seed 17`
executes a trace as synthetic CPU work on the real fleet. Run it on the master
with compatible services on every member. Six is the default compression: an
hour of arrivals becomes ten minutes, with room for actual sync and queues under
the default 15-minute workload bound. Normal admission and placement retain size,
urgency, required member and the resolved hold limit; deadlines are rebased and
compressed. Scratch git repositories create real cold/warm copies and syncs.
The command requires H1 effective-demand evidence; it never substitutes declared
sizes for unknown demand. Only `--compare` temporarily leases scheduling settings;
rehearsal installs nothing.

Startup refuses production work anywhere unless `--force`. New production arrivals
stop submissions even with `--force`; submitted work finishes up to the bound.
Expiry, Ctrl-C and failures stop synthetic processes and clean scratch trees,
member copies/stores and sync caches. Member watchdogs and recovery journals also
handle a lost controller or restarted service. Cleanup gets at most 15 additional
seconds before being reported pending; export/fidelity then follow. Pending cleanup
or an orchestration error exits unsuccessfully. No production process is stopped.

Labels use reserved `rehearsal:SESSION:ORIGINAL_LABEL`, records carry
`synthetic: true`, and synthetic data never trains production estimates, sizes,
speed ratios or sync priors. Reports exclude its request metrics; actual CPU load
stays visible. The new private trace (use `--output FILE` to name it) and command
JSON retain original label/family/kind mappings and intended-versus-recorded arrival
errors. Root leases become run grants, and fully contained nested work is included
in its root demand. Missing inputs, active carry-in and uncovered nested exposure
block explicitly; see [H4a's input and safety rules](tuning-harness.md#h4a-controlled-synthetic-fleet-rehearsal).

Every completed live command exports its own session and runs `simulate --fidelity`
on that export, reporting observed metrics alongside the full comparisons.
Tolerances remain unchanged in actual compressed milliseconds. A complete passing
rehearsal certifies tuning; a bounded recorder proves load coverage within its own
window. Certificates retain the trace/settings/build and expire after seven days
or any build change. A killed controller cannot finish export, but members clean
up and temporary settings expire back to their originals even if disconnected.
Automated tests use temporary loopback services; installed-system execution belongs
to release verification.

### Reports and single-decision replay

Scheduling is doing well when load stays low and balanced, the strongest machine is
used, the master stays responsive, and few runs fail with `fleet_busy`. An agent
tunes the values above against real history, from the CLI alone and in JSON:

1. **Report** how the fleet did over a period and how accurate the estimates were
   (`elsecall report`, its own item; until it lands, `elsecall runs`, `explain` and
   each member's `status.load_history` in `elsecall fleet`).
2. **Replay** the recorded decisions under a change, on the master:
   `elsecall replay --since 7d --set keep_local_margin=0.2`. It shows which decisions
   would flip and the estimated effect, before anything changes.
3. **Change** the master's managed `fleet-config.toml`: shared `[defaults.placement]`
   or `[defaults.admission]`, with `[members.<name>.<section>]` for differences.
   Before opting in, change the relevant member's local `config.toml` instead.
4. **Apply** with `elsecall sync push` and watch `fleet` for every member to become
   current; services restart automatically at idle. Unmanaged local files still
   require `elsecall service restart`.
5. **Compare**: report again over a period after application. Every decision records
   the values it used, so replay `--since` the restart replays only decisions made
   under the new values.

`elsecall replay [--since DURATION|TIME] [--set KEY=VALUE ...]`:

- **`--since`** takes a duration back from now (`24h`, `7d`) or an RFC 3339 time.
  The default is every retained record (30 days). At most the latest 5000 placeable
  requests are read; `limited` says when that bound applied.
- **`--set`** takes `config.toml`'s keys as `key=value` or `section.key=value`
  (`keep_local_margin=0.2`, `admission.saturated_utilization=0.95`), validated as the
  service validates them, and may be repeated. Each value applies over each
  decision's own recorded parameters. `[placement]` and `[admission]` keys replay;
  `reconsider_every` (when requests are scored again, not how) and `[estimates]`
  (records hold what history said, already resolved) are refused with
  `invalid_request`. Without `--set`, replay checks that every decision reproduces.
- **How.** Each decision is first scored again under the parameters it recorded and
  must reproduce its recorded winner and every candidate's estimate exactly; one that
  does not is counted as `not_reproduced` and never replayed. It is then scored under
  the change. Replay uses the request's first scoring, on arrival (`arrival`).
  Records from before arrival inputs were kept use their last scoring
  (`last_scoring`), whose winner a waiting request moved to only by the moving
  margin. Records from before any inputs were kept replay only `keep_local_margin`,
  its floor and its maximum, which choose between their recorded completions
  (`recorded_estimates`); one that started elsewhere than those choose, as a
  waiting request can, is `started_elsewhere_before_inputs`. Running work recorded
  without `elapsed_ms` (before it was recorded) keeps `unknown_remaining` fixed, as
  it was scored then, under any `unknown_remaining_per_elapsed`. Decisions from
  before strain replay without it until `--set` gives `strain_weight` and a
  headroom, and then only by their cores: they recorded no memory left.
- **Gates.** An `[admission]` change derives every member's gate again from its
  recorded load, as if every member had set the value.
- **Not simulated.** A flipped decision would have changed the queues, waits, load
  and copies later decisions saw. Replay re-scores each decision against what it
  actually saw, and says so in `limits`.

Its JSON names whose records it read (`member`, `since`, `until`, `records_read`,
`limited`) and holds:

- **`decisions`:** `placement` (placement decisions read), `replayed`, `flipped`,
  `replayed_from` (`arrival`, `last_scoring`, `recorded_estimates`), and
  `not_replayable`, grouped by `why` (`recorded_before_inputs`,
  `started_elsewhere_before_inputs`, `not_reproduced`, `gate_not_reproduced`,
  `invalid_parameters`) with an `explanation` and, except for the first, the latest
  1000 `run_ids`.
- **`effect`:** decisions each member won (`winners`, recorded and replayed),
  `no_winner`, `kept_on_caller`, `fleet_busy` (`recorded`; `had_a_winner`, those
  whose scoring had a place but that failed later; and `would_place`, those without
  one that have one under the change), and `completion_difference_seconds` over the
  flips (`total`, `mean`, `earlier`, `later`, `unknown`).
- **`flips`:** the latest 1000 decisions whose winner changes (`flips_truncated`
  when more did; the counts and effects include them all): `run_id`, `label`,
  `requested_at`, `verdict`, `ran_on`, `replayed_from`, `scored_at`, `recorded` and
  `replayed` (`winner`, its `completion_seconds`, the `run_level` its run estimate
  came from, `reason`), the recorded winner's
  completion under the change (`replayed.recorded_winner_completion_seconds`),
  `completion_difference_seconds` (the replayed winner's against it, both under the
  change; positive is later), and `actual` (what the recorded run took from the
  scoring: `started_after_seconds`, `run_seconds`, `completion_seconds`).

Placement decisions are made on the master, so replay there. Decisions made while
another member was master are in that member's records.

## Housekeeping of copies

Copies keep their ignored build state, so they grow, and callers create and delete
many worktrees. Each member removes the copies it holds in a **housekeeping pass**:

- **Deleted on the caller** (`caller_deleted`): the pass asks each calling member,
  over the authenticated member channel, whether the workspaces of its copies here
  still exist. Only a copy's own calling member is asked, and it answers only about
  workspaces it pushed to this member. A copy used after the question is kept.
- **Idle** (`idle`): not used for `idle_after`. A copy is used when a run is
  admitted for it and when that run ends.
- **Disk pressure** (`disk_pressure`): while the copies' volume has less free space
  than the larger of `min_free_percent` and `min_free`, copies not in use go, least
  recently used first, until it `recovered`. The outcome is `pending` if what went
  should have been enough but the volume does not show it yet. If even every copy
  not in use could not make up the shortfall, none goes and the pass reports
  `unrecoverable`.
- **Missing** (`missing`): the copy's directory was already gone; only Elsecall's
  record of it is removed.
- **Object stores** (`unreferenced`) that no copy uses go too. Stores with many packs
  have their small packs rolled up, and no object is ever dropped.

A copy is **never removed while a run uses it**, or while an admitted run is about to
attach, and removing a copy never races a sync to it: a run holds its copy from
admission to its end, and housekeeping holds a copy, or a store, exclusively while it
removes it. Offers for it meanwhile are refused as busy. A directory is removed only
if it carries the copy's mark, and it is moved aside first.

Every removal is recorded with its reason. The calling member is told which of its
copies went, and drops its sync state for them. Each member also cleans up its own
caller-side state of deleted workspaces.

Passes run every `interval`, the first within five minutes of the service starting.
They run as this machine's own **deferrable, pinned** work, so they wait behind
interactive work. With `at_deadline = "start"`, a pass that reaches its deadline goes
ahead of interactive work, still within capacity. Each has a record labelled `elsecall housekeeping`
in `elsecall runs`. A member refuses placed work only while its own *interactive*
requests wait, so a queued pass never keeps placed runs out.

- `elsecall copies` lists, quickly and as last measured:
  - each copy's calling member, caller path, location, state (`in_use` or `idle`),
    last use, when it becomes idle long enough to remove, and size;
  - each object store with its size;
  - the volume's free space against its threshold, the settings, the last pass, and
    the latest 50 removals.
- `elsecall copies prune` runs a pass now: what it removed or spared, the calling
  members asked, disk pressure and caller state. `--dry-run` reports the same and
  removes nothing; it still records the sizes it measures and the copies it finds.
  A pass with problems exits 1. A manual pass runs at once, outside admission.
- `elsecall fleet` shows each member's `status.copies`:
  - copies and stores with their bytes, as last measured, and `unmeasured_copies`;
  - the workspace volume's total and free space against its threshold (`disk`);
  - the last pass since the service started.

  `status.copies_error` says why they could not be read. Members on earlier versions
  leave both out. Only the workspace root's volume is shown; passes judge every
  volume that holds copies.

## Fleet

Every member runs the Elsecall service and listens on **its tailnet addresses only**
(TCP port 47821), discovered through the Tailscale CLI. Tailscale encrypts the
transport; it never establishes identity. Each member has its own Ed25519 key,
created on first start in `member.key` (owner-only, never logged or printed). Every
tailnet request must be signed by an enrolled member's key; anything else receives an
empty `401`, whatever the route. Responses are signed by the responding member, so the
CLI never reports state it could not verify. Requests outside a 60-second clock window
or with a reused nonce are refused, so member clocks must be roughly in sync.

Peer failures retain their kind (connect, authentication, send, receive, timeout,
protocol or verified remote refusal), phase and duration. A verified refusal has
phase `request`, since every I/O phase completed, and keeps the member's stable code
in `refusal`, such as `member_upgrading`, but never its message. `fleet` shows recent
outgoing failures from each member, `explain` shows interval context and failed
quotes, and `report.peer_io` collects both members' retained history with coverage
and truncation. Numeric tailnet endpoints do not use DNS or TLS; identity is
verified by signatures. Status and quotes retry transient I/O failures once with
100 ms backoff within a six-second total bound; each endpoint's connect is bounded
at one second. Offers and mutations never retry automatically. A failed quote
leaves that member out while placement continues with eligible responding members.
Sync and result streams keep their longer exchange/inactivity bounds. See the
[harness peer-I/O contract](tuning-harness.md#peer-io-diagnosis-and-bounds).

**Finding Macs nearby.** `elsecall fleet nearby` lists the Macs on the local network,
the first step of [Adding a Mac](add-mac.md). It browses Bonjour for `_ssh._tcp`
(Remote Login on) and `_companion-link._tcp` (most Macs while Continuity is on), keeps
the hosts whose `_device-info._tcp` model is a Mac model identifier (or SSH hosts that
report none), and prints one entry per host: `name`, `host` (such as
`macbook-pro.local`), `addresses` (IPv4 first, looked up on every interface, without loopback,
link-local or tailnet addresses, as members report theirs),
`model`, `remote_login` (`on` with `ssh_port`, or `off`) and `membership`. A Mac is a
`member` (with `member` naming it) when its host name and one of its addresses match
what that member reports; a name match alone is a `possible_member`, since default
Mac names repeat across networks, unless that member reports addresses and the Mac
has others, which makes it another Mac (`not_member`). Members report their Bonjour `local_host_name` and
`lan_addresses` in machine inspection for this, and their `ssh_host_keys` for
[unlocking](unlock-member.md). Macs that can be added come first,
then those with Remote Login off, SSH hosts without a model, and members; `next_step`
suggests only a Mac that can be added. It browses in the CLI's own process while it
asks the service for the fleet; when macOS Local Network privacy denies that process,
it fails with `local_network_denied`, and with `bonjour_unavailable` when the system's
Bonjour service does not answer. Listing is best effort: a Mac that does not
advertise itself can still be added by host name or address. Pass
`--exclude-this-mac` to omit the Mac running the command, as the Add Mac picker does.

**Adding a Mac.** `elsecall fleet add <host> --user <account>`, run on the master with
the account's password on standard input, adds a Mac with Remote Login on in one
command ([Adding a Mac](add-mac.md)). A Mac on another tailnet is refused
(`tailnet_mismatch`), and so is one whose Tailscale app is logged out
(`tailscale_offline`). A Mac without Tailscale gets Tailscale's open-source
`tailscale` and `tailscaled` in `/usr/local/bin`, with the daemon as a root
LaunchDaemon: Homebrew's bottle for its macOS, downloaded by root on the Mac and
checked against the SHA-256 pinned in this build (`crates/elsecall-peers/src/tailscale_bottle.rs`); Homebrew
itself is not installed. A Tailscale that remembers another tailnet is refused
(`tailnet_mismatch`), another daemon that does not run is refused
(`tailscale_stopped`), and Add Mac's own is installed again. A root LaunchDaemon,
`dev.elsecall.tailscale-guard`, restarts Add Mac's daemon when it crashes or hangs, but
not while it waits for a person or the internet, or where an account other than root
can replace it, which the report shows as `tailscale_restarts: false`. There is no bottle for macOS 14 (`tailscale_unavailable`). Tailscale then
offers a login link (a fresh daemon takes the Mac's Bonjour name): the command prints
it on standard error and opens it in the master's browser, where the operator
approves the Mac; a tailnet that approves devices gets its admin console instead. It
waits up to `--approval-wait` and then fails with `tailscale_login_pending`, the link in
`details.url`; running it again continues. If the firewall needs approval, the
command asks the operator to click **Allow** on the new Mac and waits up to a minute.
With `--progress json`, standard error has one event per line. The fleet window
uses these events to show steps, open Tailscale approval links, guide firewall
approval, and keep the SSH host key for retries. Over
one SSH connection that ignores the operator's SSH configuration and keys and trusts
the Mac's host key for the rest of the command, it:

1. checks the Mac before changing anything: Apple silicon and macOS 14 or later
   (`unsupported_mac`), an administrator account (`not_administrator`), a password
   sudo accepts (`sudo_refused`), a firewall that does not block all incoming
   connections (`firewall_blocks_all`), and no membership in another fleet
   (`member_of_another_fleet`);
2. checks that Git works and installs Apple Command Line Tools from Software Update
   when needed;
3. copies the master's installed build (and its window, when it has one) and runs its
   `install` when needed. It also installs the root boot starter,
   `dev.elsecall.boot.<account>`, which starts a background-session service after
   a reboot before anyone logs in. Running Add Mac again adds the starter to
   existing members.
4. lets the Application Firewall pass Elsecall, and Add Mac's `tailscaled`, when it
   filters and has no rule for them, then checks that it does (`firewall_unchanged`
   otherwise), and installs a root LaunchDaemon, `dev.elsecall.firewall-guard`, that
   allows them again within 30 seconds whenever their rule turns to Block, as it does
   when a console user leaves the firewall's prompt unanswered and logs out (see
   [Adding a Mac](add-mac.md)). The master, and Macs joined by hand, have no
   guard;
5. adds the master's `~/.ssh/id_ed25519.pub` (or `id_ecdsa`, `id_rsa`) to the account's
   `authorized_keys`, accepted only from tailnet addresses and marked
   `elsecall-master:<master>`; without a key this step is skipped and says how to make
   one. `fleet leave` and `uninstall` on the Mac remove the marked lines;
6. enrolls the Mac awaiting provisioning, verifies that the master can reach it,
   and syncs the fleet's configuration to it. With `--keep-awake-with-lid-closed`,
   it also requires the MacBook to be on AC power and disables system sleep after
   the other setup steps finish. This setting applies on battery too. With
   `--xcode-privileges`, it last installs Elsecall's Xcode helper and its
   sudoers rule on the Mac with the same password, as `elsecall tools privileges
   install` there would, so the master can copy Xcode there later
   (`member_xcode_privileges_failed` when that alone fails: the Mac has joined).

Progress lines go to standard error. The result names the `member`, the Mac's `model`,
`serial_number`, `macos_version` and `ssh_host_key` fingerprint (to compare with
About This Mac), its `readiness`, its Tailscale `tailscale_key_expiry`, each step's
outcome (`done`, `already` or `skipped`) and the `next_step`. Every step checks before
it changes anything, so running the command again continues where it stopped, and
running it on a member repairs it without changing its readiness. Before it connects to the Mac it refuses on any member but the master (`not_master`),
while a member is unreachable (`member_unavailable`), while a member runs another build
(`version_skew`), and when Tailscale reports no tailnet domain on the master
(`tailnet_domain_unknown`). An error from Elsecall on the Mac is reported as
`remote_elsecall_failed`, with the Mac's own error in `details.remote_error`. Ctrl-C
or SIGTERM stops it with `add_stopped` and ends the SSH connection. A refused password is `ssh_password_refused`; a Mac it cannot reach
is `ssh_unreachable`. The password never appears in arguments, the environment, files
or output: OpenSSH gets it through Elsecall's askpass helper from a socket in a private
directory, and sudo on standard input.

Enrolment takes a step on each machine. Member codes contain only public keys and
endpoints; carry them between machines yourself (for example over ssh):

```sh
# On the machine joining the fleet:
elsecall fleet identity            # prints data.code
# On any enrolled member (the first machine is a fleet of one, and its master):
elsecall fleet enroll <code>       # prints data.next_step: the join command
# Back on the joining machine:
elsecall fleet join <code from next_step>
elsecall fleet
```

A member enrolled with `--awaiting-provisioning`, as [Adding a Mac](add-mac.md)
does, is listed in the roster as awaiting provisioning, and `elsecall fleet` shows
its `readiness` as `awaiting_provisioning` (every other member is `ready`). Placement
leaves it out, naming it in the run's reason; work that names it with `--member`
still runs there, and configuration sync and upgrades include it as any member. It
cannot become master (`member_awaiting_provisioning`). The master installs the tools
the fleet's work pins on it and marks it ready by itself
([Fleet provisioning](fleet-provisioning.md), "Delivery 6");
`elsecall tools provisioning` shows how far it got. `elsecall fleet ready <name>` marks it
ready on every member by hand; like other roster changes it refuses while a member is
unreachable unless given `--force`. Enrolling it again keeps its readiness.

Removal also takes a step on each machine: `elsecall fleet remove <name>` on another
member, then `elsecall fleet leave` on the removed machine. A removed member's
requests are refused immediately. The master cannot be removed, and a member cannot
remove itself.

Exactly one member is **master**. Every member records which member that is; the
first machine starts as master. A member accepts placement-authority requests only from
its recorded master's key: other enrolled members are authenticated but receive
`not_master`. Placement itself arrives in later steps; `elsecall fleet check-authority
<name>` sends the minimal placement-authority request and shows whether that member
would accept placement from this one. `elsecall fleet move-master <name>`, run on any
member, moves the role. There is no automatic election, and the master cannot be
removed or `leave` without `--force`.

`enroll`, `remove`, `move-master` and `ready` update every member and refuse while any member is
unreachable (for `enroll`, other than the member being enrolled, which may not have
joined yet: it shows as `awaiting_join`, and enrolling it again prints the join step
again); `--force` changes the reachable members and reports the others as
`failed`. A forced move leaves an unreachable member trusting the old master until it
is updated. A change that some members did not record exits 1 with
`data.complete: false`; run `elsecall fleet sync` once they are back. Sync also
resolves members that changed the fleet independently (a `roster_conflict`): the
member you run it on wins, and its roster is re-issued above every epoch seen. Sync
refuses with `stale_roster`, naming the up-to-date member, when another member records
a newer roster; run it there instead, or pass `--override` to make this member's
roster win anyway. Any enrolled member can change the roster and move the master role;
membership is an operator-level trust relationship between the operator's machines,
and placement authority is what only the master holds.

`elsecall fleet` reports each member as
`reachable` (with its own `status`, including its machine inspection, and whether it
is `in_sync` with this member's roster) or `unreachable` (with an `error` such as
`member_unavailable`, `member_rejected` or `member_unverified`). Machine state is
passed through as each member reports it, so members on newer versions may add fields.

`data.attention` lists what needs an agent or a person: each item names its member,
a `category` and `code`, a message and hint, and `actions` with a ready-to-run
`elsecall` command, the member to run it on, and whether only a person can complete
it. Without `actions`, no `elsecall` command can help and the hint says what a person
does. Today a member awaiting provisioning, a member on another build than the
master, and a placed run that failed because its member lacks a tool nothing pins
(`missing_tool_pin`, on the member that placed it), and a synced change to files
that look like secrets waiting for a person (`secret_consent`), settings that take a
member away with no one at it (`unattended_setup`), and a Tailscale key about to expire
(`tailscale_key_expiry`) each get one; an item
clears when its condition does. [Fleet
attention](fleet-attention.md) describes the model and its categories.

A machine that has not joined a fleet is the master of a fleet of one only while it has
a tailnet presence. Until then `data.roster_error` says why it has no roster, with the
repair as its `hint`: `tailnet_unavailable` until Tailscale is running and logged in, or
`member_listener_unavailable` when it is but the member listener could not bind its port.
`master` is then null and `members` lists at most this machine, unreachable. Whenever
there is a roster, `roster_error` is null; an enrolled machine that loses Tailscale keeps
its roster and shows members as unreachable. The fleet window shows the reason as a
banner instead of an empty fleet.

A reachable member reports its current capacity holders in `status.active_grants`.
`total` counts held allocations and `assigned` sums their sizes in weighted cores.
`operations` lists up to the 32 largest grants, each with its run ID, kind, label
and size. Nested work sharing a grant counts once. Older members omit this field.
Labels are visible to enrolled members. Keep secrets out of operation labels.
Grant sizes describe admission capacity. Live CPU and memory use per grant are
currently unavailable.

Each member also reports its **load history** as `status.load_history`, with
`last_hour` and `last_day` up to the current second (`status.load_history_error`
says why it could not be read). Every member keeps one row per minute in
`load.sqlite`, summarised from the load samples admission takes every second
anyway, whether or not Elsecall work runs, for 30 days. A row holds machine state
only, no processes, arguments, environment values or paths:

- `cpu_mean` and `cpu_max`: whole-machine CPU utilization, 0 to 1;
- `outside_mean`: utilization beyond the share Elsecall's grants hold (outside load);
- `load_mean` and `load_max`: the kernel's one-minute load average, threads running
  or waiting for a CPU, which keeps rising past a full machine, and
  `logical_cpus`, which it compares with; absent from rows before it was kept;
- `in_use_mean` and `in_use_max`: cores Elsecall's grants held, of `capacity` and
  `weighted_cores`;
- `queued_max`: requests waiting in the member's own queue, and
  `interactive_queued_max` of them interactive ones;
- `busy_seconds`: seconds Elsecall work held cores;
- `saturated_seconds`, `saturated_busy_seconds` (while Elsecall work held cores) and
  `memory_pressure_seconds`: seconds the load gate was closed;
- `worst_memory_pressure`, `worst_thermal_state`, and the measured `speed_min` and
  `speed_max`;
- `seconds`: how many seconds were sampled.

**Outside pressure.** When something Elsecall did not start holds a member's
admission gate closed, the member says so. Each member in `elsecall fleet` has
`blocked` (also `status.blocked`), null while it admits:

```json
"blocked": {
  "reason": "memory_pressure", "level": "warning",
  "since": "2026-11-10T04:48:11Z", "attributed_at": "2026-11-10T13:09:11Z",
  "outside": [
    {"name": "fseventsd", "pid": 412, "owner": "root", "resident_bytes": 28991029248,
     "cpu_cores": 1.0, "uptime_seconds": 5367600},
    {"name": "Simulator", "pid": 8123, "owner": "this_user", "resident_bytes": 2147483648,
     "footprint_bytes": 3221225472, "cpu_cores": 0.1, "uptime_seconds": 7200}
  ]
}
```

- `reason` is `memory_pressure` (with the kernel's `level`) or `outside_saturation`
  (with `outside_utilization`, the share of the CPUs Elsecall's grants do not
  explain, and, when an overload closed the gate, `load_per_cpu`).
- `since` is when the gate closed. A member counts as blocked only once the gate has
  stayed closed for **5 minutes**, without staying open for 10 seconds in between.
  That is more than three 90-second hold limits, so link steps, simulator boots and
  indexing bursts never show. It stops being blocked once the gate has stayed open
  for a minute, so a moment's relief does not flap it. A service restart during a
  block, such as a fleet upgrade, keeps its `since`.
- `outside` lists up to five processes outside Elsecall's work, leading first: by
  resident memory under memory pressure, by CPU under saturation. Elsecall's own work
  is the service and the holders of active grants, with all their descendants, plus,
  while a grant is active, the service user's processes started since the earliest
  active grant did (simulators and build daemons a run starts are adopted by
  launchd), so during a long grant this user's newly started apps also count as
  Elsecall's. If outside processes use no more than Elsecall's own work (all of them
  for CPU; the five leading ones for memory, since resident sizes count shared pages
  in every process), the closure is not attributed outside and nothing is reported. The kernel and launchd
  are never named. Processes are named only: never their arguments, environment or
  paths. `resident_bytes` is readable for every process; `footprint_bytes`, which
  macOS weighs for memory pressure and which counts compressed pages, is present only
  where macOS lets the service read it (its own user's processes, not root daemons).
  `cpu_cores` is the average over the last minute (1.0 is one whole core).
  `attributed_at` is when they were last sampled, about once a minute.

`elsecall doctor` lists blocked members, the longest-blocked first, as
`outside_pressure`, and its `next_step` names the leading process and who can restart
it: for a root daemon, `sudo kill 412` on that member once `ps -c -o comm= -p 412`
still names it (launchd restarts the system daemons it manages); for a process whose
restart ends the session, such as WindowServer, closing apps or rebooting.
**Elsecall never stops an outside process itself.** On a member outside a
fleet, `doctor` reports the member alone, as does `GET /v1/outside-pressure` on the
local socket. Every member keeps its blocked episodes (onset, end, and the processes
last attributed) in `outside-pressure.sqlite` for 30 days after they end.

**Early warnings.** Before an outside process closes the gate, a member warns about
it. Each member in `elsecall fleet` has `outside_warnings` (also
`status.outside_warnings`), empty while nothing warrants one:

```json
"outside_warnings": [
  {"concern": "spinning", "cpu_cores": 1.0, "process": "fseventsd", "pid": 412,
   "started": "2026-09-09T08:00:00.000Z", "owner": "root",
   "since": "2026-11-08T21:00:00.000Z", "observed_at": "2026-11-09T03:05:00.000Z"}
]
```

A warning is not a block: the member keeps admitting work. Every 5 minutes, the
member samples its processes (one `ps` listing, about 20 ms) and keeps the outside
ones using at least a quarter core or 256 MiB. Elsecall's own work is told apart as
for `blocked`, so a long granted build never warns. A process that was Elsecall's own
work once, and is not any more, was left behind by a run: a build server or VM that
later grants reuse, or a stray. It never warns for `growing` or `oversized`, since a
server keeps its memory between grants. It warns for `spinning` only if it also kept
half a core or more busy while no grant held this member's capacity: in at least
three samples, and nine of ten, since it started spinning. A build server rests then;
a stray does not. A member that always has work cannot tell them apart until that
work pauses for about 15 minutes. Once told, a stray stays one until it rests in two
of three samples in a row without a grant: then it was a build server after all, and
warns again only on new evidence. A sample taken late, as after the Mac slept, does
not count as one without a grant. This user's apps started while a grant was active
count as left behind too. Each process is followed by its PID and start time, never
by name (except for `old_copies`): builds and tests are many short-lived processes,
while a daemon that spins or leaks keeps one identity for hours.

- `spinning`: over the last 6 hours, it kept 0.8 cores or more busy on average, and at
  least half a core in 90% of the 5-minute samples. A spinner squeezed by heavy work
  now and then still counts; Spotlight indexing in bursts of about half a core does
  not. `cpu_cores` is the 6-hour average. The warning ends once three samples in a
  row (15 minutes) see the process below half a core, whatever the average still
  says, and continues if it spins again within the hour.
- `growing`: over the last 6 hours, its memory rose by at least 1 GiB and 25%, steadily
  (each quarter of the window above the one before, which an app loading a project
  once does not do), to at least 2 GiB or 5% of physical memory, whichever is more.
  `memory_bytes` and `growth_bytes_per_hour`.
- `oversized`: it held a quarter of physical memory or more in every sample of the
  last hour. `memory_bytes` and `share_of_memory`. It replaces `growing` for the same
  process.
- `old_copies`: two or more process families with the same name, such as simulators,
  have each run for a day or more, and together held 15% of physical memory or more in
  the latest sample and nine of ten over the last hour. A family is a process launchd
  started, or adopted, with everything below it, so an app with many helpers is one.
  `copies`, `memory_bytes` and `share_of_memory` are all of them together; `pid` and
  `started` are the oldest's, and the warning goes on when that one quits. Unlike the
  others, it counts what Elsecall's own past runs left behind, and leaves out only
  families that hold a run or lease now. It covers this user's processes, except the
  services macOS runs for apps (`com.apple.…`), such as Safari's tabs.

Memory is the footprint where macOS lets the service read it, and the resident size
otherwise (root daemons). A window is judged only once samples cover all of it (at
least 80% of its samples taken, reaching back to its start) and the process lived
through it; a Mac asleep for more than about an hour of the window is not judged
until the window has passed. Samples are kept for 12 hours in
`outside-processes.sqlite`, so a service restart does not restart a window. A
restarted service shows no warnings until its first sample; that sample brings back
the warnings it had whose processes, by PID and start time, still run and that held
within the last hour, until its second sample confirms or ends them, and ends the
rest, so a warning never outlives its process or a reboot. `since` is as far back
as the samples show the concern holding, and keeps its first value while the
concern holds. A warning ends when a sample no longer shows
it, for example once the process was restarted; one that holds again within an hour
continues. Warnings are kept for 30 days after they end, for reports.

In the 2026-11-10 incident, a hung `fseventsd` held a core in every idle minute from
Nov 8 21:00Z; `spinning` would have shown from about Nov 9 03:00Z, 26 hours before
memory pressure closed the gate.

`elsecall doctor` lists them, the longest-standing first, as `outside_warnings`.
When nothing more urgent needs doing (unhealthy service, version skew, a stale
LaunchAgent, a blocked member, service configuration), its `next_step` names the
process and who can restart it, as for a blocked member. **Elsecall never stops an
outside process itself.** `GET /v1/outside-pressure` on the local socket also
returns this member's `warnings`.

**Firewall.** When the macOS Application Firewall is on, it drops tailnet connections
to Elsecall's executable unless the firewall has a rule allowing it; loopback is never
filtered. Elsecall has no Developer ID signature, so the rule is not added
automatically, and adding one needs administrator rights. `install` and `doctor`
report `member_listener_firewall`: `unfiltered`, `allowed`, `unknown`, or `blocked`
with the commands to run. On an enrolled member, `doctor` is unhealthy while it is
`blocked` or while fleet state is unavailable (`member_identity_error`). The rule belongs
to the executable at `~/Library/Application Support/Elsecall/elsecall`; check `doctor`
after each update, including `fleet upgrade`. A Mac added with Add Mac has a root guard
that allows the rule again whenever it turns to Block; run Add Mac again on a member
added before it existed to install it.

If the member key or fleet record is unreadable, the service still starts: `status` and
`machine` keep working, the member listener stays closed, and every `fleet` command
returns the problem (such as `invalid_fleet_state`) with its repair. Only the service
reads `member.key`; the CLI asks the service to sign on its behalf.

## Updating macOS

Run these commands on the enrolled master with matching Elsecall builds across the fleet.
`elsecall fleet macos-update plan` lists the booted OS version and Apple build, AC power,
admission capacity and exact macOS labels offered by Software Update. It lists other
members alphabetically and the master last. A scan error belongs to the member that
reported it. `elsecall fleet macos-update status` reads fleet readiness and the
outstanding restart without scanning Apple's catalog.

Choose an exact label from the plan. To update the whole fleet, supply an executable
that retrieves the administrator volume owner's login password for each Mac:

```sh
elsecall fleet macos-update plan
elsecall fleet macos-update apply --label 'macOS 27.2.1-26B131' \
  --password-helper /path/to/owner-password-helper
```

Elsecall invokes the helper on the master with the enrolled member name and public
key as two arguments. Match the key against the intended Mac before writing one
password line to stdout. Exit nonzero when the credential is unavailable. A helper
can use an existing password manager. Its stderr is discarded. Apple authenticates
the account running Elsecall on the target, which must be an administrator and
volume owner. A remote password travels on stdin through a sealed run pinned to
the enrolled public key. SSH access is unnecessary.

For a one-off upgrade an agent can pipe a single credential for the named next Mac:

```sh
owner-password-for macbook-pro | elsecall fleet macos-update apply \
  --member macbook-pro --label 'macOS 27.2.1-26B131'
```

`owner-password-for` stands for your credential source. Elsecall checks the named
member's turn before reading stdin. It waits for idle capacity, checks AC power,
and reserves admission before asking Apple's installer to download, accept the
license, install and restart. An outbound placement or another running job blocks
the restart. Admission stays closed while the installer run is alive, including
up to five minutes for Apple's shutdown countdown. If the run disconnects or
Apple delays shutdown beyond that interval, admission reopens. The restart
record continues to block the next update until verification. The next member starts only after the previous Mac is reachable, ready
and reports the exact version and build. `--wait` bounds each wait for idle capacity
or boot verification (default 45 minutes). Apple's download and installation have
their own duration.

The master records the member, enrolled key, target and roster epoch before dispatch.
Re-running apply reconciles the recorded restart. A disconnected installer or a
successful exit alone cannot verify a boot. After the master restarts, run
`elsecall fleet macos-update status` to see the new builds and `pending_verified`.
Re-running apply clears a verified request without reading another password.
If a Mac stays offline, it may be waiting for its FileVault password:
[`elsecall fleet unlock`](unlock-member.md) gives it that from another member on the same
network. Otherwise check its console, Tailscale and the Elsecall service. If Apple's installer failed, confirm on the member that
installation stopped before releasing the record with
`elsecall fleet macos-update clear-pending --member NAME --label LABEL` and retrying.

## Upgrading the fleet

Install the signed release on the master and register it, then distribute that
build. Or build from source on the master instead:

```sh
mise use -g packslip:github.com/damian-kolasinski/elsecall@0.1.0   # on the master
elsecall install
elsecall fleet upgrade                                              # every other member
elsecall fleet upgrade --member macbook-pro                        # one member
```

```sh
mise run build && ./target/release/elsecall install   # on the master, from source
elsecall fleet upgrade
elsecall fleet upgrade --member macbook-pro --executable ./target/release/elsecall
```

The master sends its installed executable, or the build `--executable` names (to try
a build on one member first), over the authenticated member channel. Only the
recorded master may: a member refuses anyone else with `not_master`, since installing
a build is running code on it. Each member, at the same time as the others:

1. **Verifies.** The master signs a manifest with its member key: the content's
   SHA-256 digest and size, the member it is for, the platform and architectures the
   executable runs on, and the wait bound. The member checks the signature against
   its recorded master's key, receives the content, and refuses it with
   `digest_mismatch` if it does not match, `wrong_platform` if its Mach-O header is
   not a macOS executable for the member's architecture, or `manifest_unverified` /
   `manifest_expired`. Nothing changes on a refusal.
2. **Waits for its work.** From then on the member turns away runs other members
   would place on it (it answers placement with `member_upgrading`, so placement uses
   the others) and waits until nothing the restart would cut short is in flight, for
   at most `--wait` (default 5m, at most 1h). That is runs placed between it and
   other members, a placement on its way to a member, and a queued request from a
   caller that does not say it asks again (an older `elsecall`). A member still on
   a build from before this rule waits for all its runs and leases instead. Local runs and leases keep running through the
   restart and the new service holds them; the CLI's queued requests wait for the
   new service and ask it again (see "Admission and leases"). Neither is waited
   for. If awaited work remains, the member is `deferred`: nothing is installed, its
   work keeps running, and the report lists the work it waited for. Running work is
   never stopped.

   Elsecall's own work, such as housekeeping and its fidelity drift check, is
   marked `internal: true` in the report. While the member waits, its queued
   internal requests are held, so none starts only to be cut short by the restart,
   and they are not waited for: the restart ends them and the new service asks
   again on its own schedule. A deferred or interrupted upgrade releases them.
   Waiting for them could last forever, because a member whose gate stays closed
   (for example under sustained memory pressure) admits nothing, and housekeeping
   asks again every interval. A running internal pass is waited for like any other
   work. It was admitted, so it ends by itself, and stopping it partway through a
   removal or a compaction would leave work for the next pass.
3. **Installs and confirms.** A helper process installs the build through the same
   owned, atomic installation `elsecall install` uses (same executable path, same
   session, same LaunchAgent), restarts the service, and waits up to 20 seconds for
   the new service to answer with the new build ID, reach its fleet identity, and
   stay up. If `install` refuses before stopping anything (for example another
   install is running), the member is `interrupted` and keeps its service as it was.

   An upgrade needs no one at the member's keyboard. A service in the desktop
   session that no one is signed in to could not restart there, so the helper
   installs it in the background session instead, which the account can start on
   its own; a rollback keeps that session. The move lasts: the service no longer
   starts at a desktop login, only through the boot starter, and
   `elsecall install --session desktop` there moves it back. A member whose build
   runs again reports `moved_to_background` with `starts_at_boot`, whether its boot
   starter brings the service back after a restart. Without a current one,
   `next_step` says how to add it from the master: Add Mac for the member again, or
   `elsecall service start-at-boot` on it, either with an administrator's password.
   A member on a build from before this move is `interrupted` with
   `desktop_unavailable` instead; the master's hint gives the commands to move it
   over ssh, after which upgrades reach it again. If the service manager cannot see
   the running service at all, `install` refuses with `service_still_running`
   before writing anything, and the member is `interrupted` with its service as it
   was.

   The helper is the build being replaced, so it writes that build's LaunchAgent; a
   change to the LaunchAgent takes effect at the member's next install, which
   `elsecall doctor` there flags as `launch_agent_current: false`.
4. **Rolls back.** If the new build does not become ready, the helper installs the
   previous executable the same way and confirms it, so the member keeps a working
   service; the report says `rolled_back` with the build's error.

The command waits for every member and exits 0 only if each now runs the build.
`data.distributed` names the build (`build`, `digest`, `size`, `architectures`,
`source`), and each member in `data.members` has an `outcome`:

| Outcome | Meaning |
| --- | --- |
| `upgraded` | Runs the build and is ready (`from`, `running`) |
| `already_current` | Already ran it; nothing was sent |
| `rolled_back` | The build did not become ready (`error`, such as `startup_failed`); the previous build runs again (`running`) |
| `rollback_failed` | Neither build became ready; `error.hint` says how to restore the previous build by hand |
| `deferred` | Work a restart would cut short was still in flight when the wait ended (`in_flight`); run the command again later or with a longer `--wait` |
| `refused` | The member refused the build (`error.code`); nothing changed |
| `interrupted` | The attempt ended before anything was installed, such as a service restart while it waited |
| `unreachable` | The member could not be reached; nothing was sent |
| `unknown` | The member did not report how it ended in time (`last_state`); check `elsecall fleet` |

The master itself is not upgraded over the fleet: `install` or a release update updates
it, and a release update then distributes its build like this (see "Update a release"). A member's
latest upgrade is recorded in `upgrade/state.json` in its state directory, which the
restarted service reports; logs record upgrade events, IDs, build IDs and codes.

**Versions.** `elsecall fleet` shows each member's `build` (`version` and `build`
ID) and `version_skew` (whether it differs from the master's), and `data.version_skew`
lists the members on another build with the repair. `doctor` shows the same as
`fleet_builds` and `version_skew`; skew does not change doctor's verdict about this
machine, but its `next_step` points at the repair. The fleet window shows each member's
release and marks one on another build than the master as outdated (or newer, or another
build of the same version), with a line naming those members and the repair. Until
members run one build:

- **Refused with `version_skew`:** work between members on different builds:
  placement (quotes, placed runs and their channels), configuration sync, workspace
  checks during housekeeping and gathering reports. A placeable run therefore stays
  off a skewed member, `run --member` on one fails, and `report` lists it with
  `records_error.code` `version_skew`. Each refusal's hint is to run `fleet upgrade`.
- **Always open:** member status (so `fleet` shows the skew), the roster (enrolment,
  removal, moving the master, `fleet sync`), `fleet check-authority`, and the upgrade
  itself, whose wire format is frozen, so a member on any build that has upgrades
  can always be brought forward.

Builds from before upgrades name no build and are not refused; install a build with
upgrades on such a member once by hand (copy it over and run its `install`), and
later builds can be upgraded over the fleet.

**Firewall.** The upgraded executable keeps its path, so the Application Firewall
rule for it (see "Fleet") keeps applying. Check `member_listener_firewall` in
`doctor` on upgraded members.

## Configuration sync

The master mirrors declared configuration and secret files, such as a repository's
git-ignored `~/.config/<app>` credentials, to every member, so a run placed on
another member reads the same configuration as a local one. Only files and
directories the operator declares and enables are synced: never environment
variables, tool logins or keychain items. Elsecall's own service settings have a
separate typed attachment on the same channel; opt in with `sync service` as
[documented here](service-config-sync-slice.md). Ordinary mirrored paths still
cannot target `config.toml` or Elsecall's state.

**Declare** paths in the master's `config.toml`, relative to home; each maps to the
same path below each member's own home. `sync` commands read the declaration when
they run, so no restart is needed:

```toml
[sync]
paths = ["~/.config/acme-ios"]
```

A path is refused (`invalid_configuration`, and again by every member on arrival)
when it is home itself, not below home, not printable ASCII (APFS folds other
letters onto ASCII ones), contains `.` or `..`, overlaps another declared path, or
is, lies inside or contains `~/.ssh/authorized_keys` (or `authorized_keys2`, `rc`,
`environment` there), the login keychain
(`~/Library/Keychains/login.keychain-db`), `~/Library/LaunchAgents`,
`~/Library/Application Support/Elsecall`, `~/.elsecall` or `~/.local/bin`, compared
case-insensitively. A path inside `~/.ssh`, `~/.gnupg` or `~/Library/Keychains`,
such as `~/.ssh/id_ed25519`, may be synced, and every change to it is asked about
first (below); `~/.ssh` as a whole stays refused, since it holds `authorized_keys`.
Each member also refuses a path that overlaps its workspace root, and a path that
really resolves (through links above it, or as the file system names it) somewhere
refused, into one of those three places when the path does not name it, or outside
home; that check comes before any directory is created. At most 16 paths, 4,000 files and
directories, 16 MiB per file and 64 MiB in all are synced.

The master syncs only enabled paths its own `[sync] paths` declares. An enabled path
it no longer declares, for example on a member that just became master, is
**paused**: members keep it as last synced, and `sync status` lists it under the
master's `paused`, until it is declared there again or disabled.

**Plan, then enable.** The fleet window's **Configuration → File sync** tab
can declare a path, review the fleet-wide plan, and approve it. It shows
secret-looking file names, planned changes and backups, and delivery status.
The equivalent commands on the master are:

```sh
elsecall sync plan                                   # every declared or enabled path
elsecall sync enable ~/.config/acme-ios         # shows the plan and its plan_id
elsecall sync enable ~/.config/acme-ios --confirm <plan_id>
```

The plan lists, per member and per file, what syncing would do: `added`,
`changed`, `removed`, `mode_changed`, `locally_edited` or `overridden`, with
`backup: true` where the member's own version is kept before it is replaced. Files
are named and shown by short fingerprints, never by content. `--confirm` enables
exactly the plan with that ID; if anything changed since, it refuses with
`plan_changed` and shows the new plan. A path missing on the master is refused, since
enabling it would remove it everywhere. `elsecall sync disable <path>` works the same
way and stops syncing: every member keeps its files as they are, overrides and
backups included.

**Secret-looking files are asked about, not blocked.** A file looks like a secret
by its name (`.env*`, `*.pem`, `*.p12`, `*.key`, `id_*`, `.netrc`, `hosts.yml`,
`*.mobileprovision`, keychains), its place (inside `~/.ssh`, `~/.gnupg` or
`~/Library/Keychains`), its permissions (owner-only while the synced directory is
not) or its content (a private key's header, a known token prefix, a value assigned
to a secret's name or a generated-looking value); a file naming the master's home
folder, which differs on other members, is asked about too. The plan lists such
files under `secret_looking`, by name and reason; enabling the plan syncs them as
shown. After that, a change that adds or changes one waits on the master: the path
keeps its last synced state on every member, `elsecall fleet` shows a
`secret_consent` attention item naming the files, and a person confirms it:

```sh
elsecall sync consent ~/.config/acme-ios                       # what waits, and its consent_id
elsecall sync consent ~/.config/acme-ios --confirm <consent_id>          # this change only
elsecall sync consent ~/.config/acme-ios --confirm <consent_id> --always # and later ones
```

Without `--always`, the next change to those files asks again; with it, they sync
unasked from then on, and a new secret-looking file in the path is asked about. The
consent travels with the synced set, so it survives a master move. `sync consent
--confirm`, and `sync enable --confirm` for a plan listing secret-looking files,
need a terminal on standard input and error, so an agent's tool call cannot confirm
by accident (`person_required`); this is a guard, not a security boundary, since
anything running as the operator could attach one.

**Status and pushing**, from any member:

```sh
elsecall sync status          # every member: in_sync, pending, locally_edited, source
elsecall sync push            # asks the master to push its current files now
elsecall sync push --member <name>   # only that member, and only if it differs
elsecall sync history         # this member's records: paths, sizes, fingerprints, outcomes
```

`elsecall fleet` shows each member's `config_sync` state, and its
`status.config_sync` holds the details. `sync status` lists each member's overridden
files, files that differ (local edits not yet backed up, overrides not yet applied)
and backups with their location.

**How it syncs.**

- The master's files are the truth. Nothing runs in the background: sync happens
  when you enable or disable a path, run `sync push`, or move the master role. The
  master then checks the enabled paths (reading again only files whose size, times
  or inode changed), issues a new generation if they changed, and pushes it. After
  editing a synced file on the master, or enrolling a member, run `sync push` to
  update every member at once. A placed run also brings its member up to date
  before it starts, pushing only if the member differs, so placed runs always see
  the master's current files; if that fails, a placeable run goes to another member
  or the caller, and a run required on that member fails with `config_sync_failed`
  (see "Running on another member").
- Each member is synced independently: pushes to the same member happen one at a
  time, while a slow or unreachable member never delays syncs to the others. The
  master scans and issues one generation at a time, and every push sends a whole
  generation: one issued meanwhile goes out with the next sync.
- Content, deletions and permissions are mirrored. Members hold synced paths
  owner-only: directories 0700, files the master's owner permission bits (0600, or
  0700 for an executable), never group or other access. Links, special files and
  `.git` directories inside a synced path are not synced; plans list them as
  `skipped`. A member whose copy holds such entries keeps its whole previous tree
  as a backup when sync replaces it; the master's own are never touched.
- Content moves only over the authenticated member channel, sealed with keys both
  members sign, as placed runs are. A member accepts a push only from its recorded
  master's key. It receives and verifies all content before anything changes, then
  replaces each path in one atomic step (the new tree is built beside it and swapped
  in), so a lost connection or a failed push leaves the previous state in place.
- Every member keeps an exact replica of the synced set, without its overrides, in
  Elsecall's state (`config-sync/`, owner-only), so any member can become master
  without loss.

**Overrides.** A member that needs its own value for a synced file puts it in
`~/.elsecall/sync-overrides/` at the same home-relative path, for example
`~/.elsecall/sync-overrides/.config/acme-ios/.env` (the directory is created
0700). Override files win at the declared path, are applied at each sync (`sync push`
applies a changed one), and are never touched by sync; an override that is a single file
replaces the whole path. There is no templating. On the master, overrides are
written in place, file by file, and overridden files keep the values last issued to
the fleet; removing an override there restores the fleet's value, which is never
pushed from the override.

**Local edits.** A member's file that was edited since the last sync is reported as
`locally_edited`. At the next sync the master still wins: the member first backs the
local version up, owner-only, in `config-sync/backups/` in Elsecall's state, and lists
it in `sync status` (once per distinct content; at most 20 backups per file, older
ones removed and counted). Content a member had before it first synced a path is
backed up the same way, and so is anything a former master changed but never pushed.
Backup fingerprints use a key only that member holds.

**Moving the master.** `elsecall fleet move-master <name>` first has the old master
push its final state, then checks that every member holds it; only then does the
role move, and its report includes `config_sync`. It refuses
(`config_sync_handover_failed`, `config_sync_incomplete`) unless `--force`. Forced
with the old master unreachable, the new master's replica becomes the truth, and the
report warns that changes the old master never pushed are lost to the fleet; when the
old master returns as a member, its differing files are backed up before they are
replaced. A member that becomes master first restores its replica, backing up any
local edits, so its own drift never becomes the fleet's truth. After a handover's
final push the old master issues nothing for 30 seconds while the role moves. The
synced set travels with the role; paths the new master does not declare are paused.

**Removing a member** stops pushes to it. Its files stay as they were last applied.

Values never appear in logs, records, status or command output: only file names,
sizes and fingerprints, keyed with a random fleet key that stays in replicas and the
sealed channel, so a fingerprint cannot be checked against guessed values.

## Diagnosis and removal

```sh
elsecall doctor
elsecall service restart
# The doctor output also reports this log path:
tail -n 50 "$HOME/Library/Application Support/Elsecall/service.log"
```

`service_unavailable` means no connection could be made. Use `doctor` to distinguish
missing installation, unloaded service and unsafe state permissions. `install`
repairs missing owned files and starts an unloaded service. On a
`service_manager_error`, inspect the registration in the installation's session:

```sh
launchctl print "gui/$(id -u)/dev.elsecall.agent"   # desktop session
launchctl print "user/$(id -u)/dev.elsecall.agent"  # background session
launchctl print "system/dev.elsecall.boot.$(id -un)" # its boot starter
```

For foreground diagnosis, first unload the LaunchAgent to prevent competing
instances (use the `user/` domain for a background installation), then run `serve`:

```sh
launchctl bootout "gui/$(id -u)/dev.elsecall.agent"
elsecall serve
# After stopping the foreground process with Ctrl-C:
elsecall service restart
```

Do not delete lock files while a process is running. A crashed process releases its
OS lock automatically; the next service safely removes the stale socket. Logs
contain lifecycle events and errors, never environment dumps, request payloads
or secret values. `service.log.1` is the newest archive; all log files are mode
0600. `doctor` reports logical and allocated state bytes, per-entry sizes and
warnings for unusually large logs, databases or other state. Size warnings are
advisory and include retention guidance; they do not change API health. See
[State retention](state-retention.md).

### Uninstall

```sh
elsecall uninstall
```

Uninstall removes the owned CLI and LaunchAgent links, executable, configuration,
request records, receipt, socket, locks, current and rotated logs, member key, fleet roster and upgrade
record, the service's own state (load, outside-pressure, peer-I/O and tuning databases,
caller caches, and onboarding operations earlier builds kept), and the fleet window's
`~/Applications/Elsecall.app` when Elsecall published it (another application at that
path is kept), and the agent skill stubs and exported copies Elsecall wrote into
each agent's skills folder (reported under `agent_skill`; other skills are kept).
An open window closes itself within a few seconds, once it can reach
neither the service nor its app. While the
machine is enrolled in a fleet, uninstall refuses with `fleet_member` unless given
`--force`, because a reinstalled machine has a new key and must be enrolled again.

Some state stays because a later install still needs it or because it is the
operator's: configuration sync state while `config-sync/backups/` holds this member's
own earlier versions of synced files (the state indexes them); the copy catalog
(`copies.sqlite`, `copies/`) while copies of other members' workspaces are recorded,
since the copies live outside the state directory, under `~/.elsecall/workspaces` or at
their callers' paths, and a later install's housekeeping removes them through it;
`rehearsal-session.json` after an interrupted rehearsal; workload migration backups;
and a master's `fleet-config.toml`, `fleet-tools.toml` and `service-config-backups/`.
Shared parent directories and unrecognized files are preserved. When anything
stays, uninstall still succeeds and lists it under `kept`: the state directory and
the names left in it. The root boot starter stays too, since removing it needs an
administrator: uninstall lists it under `boot_start_kept` with the two `sudo`
commands that remove it. Without an installation it does nothing at boot, and a
later install uses it again.

After the installation is gone, uninstall removes Elsecall's request from the global
mise configuration that holds it, which the one-command installer added, with
`mise unuse`, then deletes the releases nothing else requests with `mise prune`, so
`elsecall` no longer resolves through mise. Requests in project configurations, and
the releases they or running programs use, stay. It finds mise in mise's usual
install locations, then on `PATH`, where the installer also looks. `mise` in the output is:

| `state` | Meaning |
| --- | --- |
| `removed` | Removed from `config`, which requested `version`; `pruned` is false when the prune failed and the releases stayed |
| `absent` | mise holds no global request, or has no packslip backend and so cannot resolve one |
| `no_mise` | No mise was found |
| `kept` | Left as asked with `--keep-mise` |
| `failed` | Reading or removing the request failed; `error.hint` names the `mise unuse` command to run instead. Uninstall exits 1, after removing everything else |

mise itself stays, since other tools may use it. A refused uninstall, such as one
of an enrolled member without `--force`, leaves mise alone. If an installation
link was replaced by something else, removal
stops with a conflict instead of deleting it. Repeating uninstall after a clean
removal succeeds. Build outputs in this repository are separate from the installed
application.

## Development and verification

```sh
mise run check
# While iterating: only the tests the branch's changes can affect.
mise run check:affected
# Chosen tests, on whichever Mac of the fleet can finish them first:
mise run test -p elsecall-fleet
mise run build
# Timing budgets, measured serially against same-run baselines:
mise run perf

# Direct verification without consumer admission:
cargo fmt --all -- --check
cargo clippy --workspace --locked --all-targets -- -D warnings
python3 scripts/test-environment.py cargo nextest run --workspace --locked
python3 scripts/test-environment.py cargo test --doc --workspace --locked
```

On macOS a full check stops early if Metal reports no devices for the UI
tests. A local check probes before queueing and on entry after admission.
A placed check probes on the chosen Mac. If Python cannot query Metal, the
tests still run and decide. A partial affected check keeps its selected tests.

From the fleet master, `mise run check -- --member mac-mini` runs the full
gate in that member's copy of this worktree under one admission. Use it when
the local queue is long or the session cannot access Metal. Choose a trusted
Mac with the project tools, Python 3.11 or newer and a working Metal session.
If the checkout has `mergegate/main`, the member needs the same merge base.
Tracking that branch carries it into the copy. The command returns the test
output and exit status. Build products and the JUnit report stay in the copy.
Only count a pass for the tree that was sent. Run locally to update goldens.

The same option places affected checks. For example,
`mise run check:affected -- --member mac-mini --base HEAD --dry-run` plans
checks for local edits using the caller's HEAD. Omit `--dry-run` to run the
plan. The caller resolves the comparison base before dispatch, so a branch
name only needs to exist on the caller. If the caller cannot resolve a base,
choose a valid revision or run the full check on the member.

Tests run under [cargo-nextest](https://nexte.st), which `mise install` provides:
each test in its own process, across all test binaries at once. A failure never
stops the run, so one report shows every failing test, and nothing is retried.
`.config/nextest.toml` starts the longest tests first, reports a test still running
after a minute and stops one after ten. Per-test results and durations are written
to `target/nextest/default/junit.xml`. A test runs alone in its process, so it
cannot rely on another test having run first, and ports for member services are
reserved across test processes. nextest does not run doctests, so the check runs
them after it with `cargo test --doc`.

Most tests wait on real timers and services more than they compute, so
`scripts/test-environment.py` runs two per core instead of nextest's one, except
in CI. Set `NEXTEST_TEST_THREADS` to choose another number, such as the core count
when a timing failure needs a quieter machine to investigate.

The files in `tests/` are modules of one test binary, `integration`, rooted at
`tests/main.rs`: a change to the library relinks one binary instead of one per
file, and the modules the tests share (`tests/processes/`, `tests/members/`, ...)
build once. A new test file needs its `mod` line in `tests/main.rs`, and reaches
a shared module as `crate::processes`. Test names start with their file's module
(`placement::...`), so
`mise run test -E 'binary_id(elsecall::integration) & test(/^placement::/)'`
runs one file's tests.

`mise run test` passes its arguments to nextest and is placeable (see
"Placement"): with a fleet, the master runs it on the member that can finish it
first, in that member's copy of this checkout, and on this Mac otherwise. A
focused run takes seconds, so it should not queue behind heavy work here while
another Mac is idle. It waits up to 10 minutes for room, or
`ELSECALL_HOLD_LIMIT`. It carries `ELSECALL_UI_SKIP_GOLDENS` and
`NEXTEST_TEST_THREADS` along, and stays on this Mac when `ELSECALL_UI_BLESS` or
`EC_TEST_PERF` is set. A run on another member leaves its `junit.xml` there. Without
`-p` it looks in every crate. `mise run check` stays on this Mac unless given
`--member`, and `mise run build` always does.

`mise run check:affected` compares the branch with its merge base on
`mergegate/main` (or `--base REF`), including uncommitted and untracked files, and
runs formatting, Clippy and the module shape check (`scripts/module_shape.py`) for
the whole workspace, then only the tests those
paths can affect. `--dry-run` prints each changed path, what it selects and the
commands. A change to the `elsecall` library or executable, a manifest, the lock
file, the toolchain or the test environment runs every test. A test file runs
its own tests; a shared test module runs its own and those of every test file
using it; a crate's file runs that crate's tests and those of every package
depending on it. Paths under `distribution/` and `scripts/` run their Python tests.

When every selected Rust test belongs to one integration target, the affected
check passes `--test=NAME` to Cargo alongside nextest's filter. To reproduce
a failing test from `tests/` under admission, keep `--workspace --locked` and
add `--test=integration` to your nextest command. Cargo can leave the other
test binaries unbuilt. A selection that includes a library or another test
binary keeps the wider build.

Other files are followed through the Rust, Python and shell sources naming them, down
to one file's unit tests when only its `#[cfg(test)]` modules include them. A
test that reads a file must name it, as `include_str!` does; one that builds the
path at run time is missed unless a directory it names contains the file.
Documentation and CI files nothing names select no tests. A path no rule covers
runs everything. Whenever the selection is everything, the task runs
`mise run check` itself under the existing admission. A successful full run
satisfies the submission gate for the unchanged tree. After any edits, a
partial check or a dry run, run `mise run check` before submitting.

That local run is the gate for a change: pull requests get no full CI run, only the
privacy scan, the privacy guards' own tests and the module shape check, in seconds. CI runs the same `mise run check`
(`.github/workflows/check.yml`, with compiled dependencies cached from `main`) on
each change that lands on `main`, testing the newest commit when several land during
one run, and on a release's tag, which publishes nothing until that run passed.
`gh workflow run check.yml --ref BRANCH` runs it on a branch, to try a change to the
check itself before it lands. A packaging change that lands on `main` also builds,
smoke-tests and installs the archive (`.github/workflows/release.yml`), so a
packaging mistake shows before the next release. While Check, Module shape,
Privacy or that packaging build (Release) fails on `main`, that workflow's issue, `main is red: <workflow>` labelled
`main-red`, stays open (`.github/workflows/main-status.yml`): each failed run
comments on it, and the workflow's next passing run closes it. A run that GitHub
found no runner for says nothing about the code: it runs again, up to three
attempts unless a later run will test `main` anyway, and only then counts, as
untested.

The mise tasks use the consumer entry pattern in `elsecall skill show integrate`.
The repository contains no workload policy. Set label rules for `elsecall check`,
`elsecall check affected`, `elsecall check plan` (dry runs), `elsecall test` and
`elsecall build`, and `when_unavailable = "run"` if desired, in personal
`workloads.toml`. Without explicit sizes, Elsecall learns them from completed runs.
Scripts run directly when Elsecall is missing; `ELSECALL=off mise run check` uses
the usual escape hatch.
Tests require Python 3 to remove inherited `ELSECALL_*` controls (including
`ELSECALL_ADMISSION`) and `ELSECALL` before launching the test suite.
`ELSECALL_UI_SKIP_GOLDENS` and `ELSECALL_UI_BLESS` are kept; they select desktop
golden tests, not admission. Fixture subprocesses independently clear every
`ELSECALL_*` control before adding their own settings.

Normal checks exercise the performance fixtures and assert their functional
results. `mise run perf` also enforces timing budgets, one test at a time; run it
without synthetic CPU hogs or competing benchmarks. See
[test-reliability-slice.md](test-reliability-slice.md) for the causes, baseline
rules, sizing measurements and repeated loaded-machine validation.

The test suite uses temporary homes and never registers a real LaunchAgent. It
runs real CLI/service processes and local sockets, and fakes only external machine
observation and service-manager boundaries where needed. Fleet tests run several real
services in separate temporary homes; `ELSECALL_TAILNET_NAME`,
`ELSECALL_TAILNET_ADDRESSES` (tailnet or loopback addresses only) and
`ELSECALL_FLEET_PORT` replace Tailscale discovery so loopback stands in for the
tailnet. For services that tests start, `ELSECALL_UNATTENDED=file:PATH` scripts the
settings a member reports for running unattended, which otherwise it leaves out, and
`ELSECALL_MACHINE_LOAD=idle` reports the
machine as idle, since its real load comes from unrelated work.
`ELSECALL_MACHINE_SPEED=1` fixes the speed observation for fixtures so their
startup does not launch competing CPU calibrations; the dedicated calibration
test still measures the real provider. Tests of placement override that speed.

`ELSECALL_SAME_PATH_BASE` puts same-path copies under a directory, since a member on
the caller's own machine would otherwise copy onto the caller's working tree.
`ELSECALL_HOUSEKEEPING_CLOCK` names a file holding the time housekeeping judges
idleness by, and `ELSECALL_SIMULATED_VOLUME` a file describing a volume
(`{"total_bytes", "used_elsewhere_bytes"}`) whose free space shrinks with the workspace
root. A service with either set logs `test_seam_in_use`. Upgrade tests install
real services with `ELSECALL_SERVICE_MANAGER=process`, which runs the installed
service as a plain background process instead of a LaunchAgent (logged as
`test_seam_in_use` too; debug builds only). Socket tests require an
execution environment that permits Unix sockets. CI runs the same checks on macOS.
See [local-slice.md](local-slice.md) for decisions, installed-system verification
and limitations, [admission-slice.md](admission-slice.md) for admission, leases,
records and `run`, [fleet-membership.md](fleet-membership.md) for fleet
membership, [remote-run-slice.md](remote-run-slice.md) for runs on another
member, [consumer-kit-slice.md](consumer-kit-slice.md) for label rules,
consumer controls and failure lines,
[housekeeping-slice.md](housekeeping-slice.md) for housekeeping of copies, and
[config-sync-slice.md](config-sync-slice.md) for configuration sync, and
[fleet-upgrade-slice.md](fleet-upgrade-slice.md) for upgrading the fleet, and
[fleet-attention.md](fleet-attention.md) for what in the fleet needs attention. Review is
submitted through the operator's Mergegate hub.

Optional typed workload declarations and grant-bound terminal observations are described in [the workload metadata contract](workload-metadata-contract.md). They preserve existing estimation and placement behavior.
