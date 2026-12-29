# Early warning for outside processes that spin or grow

On 2026-11-10 a hung `fseventsd` on macbook-pro had spun a core for days and grown
to a 56 GB footprint before memory pressure closed the member's gate at 04:48Z and
kept it out of the fleet for eight hours. The outside-pressure slice says so once the
gate is closed. This slice warns before: an outside process that has spun about a
core, or grown in memory, for hours shows per member in `elsecall fleet` and
`elsecall doctor`, as a warning and not a block, and as findings in `elsecall
report`. User-facing behaviour is in [Fleet](reference.md#fleet) under "Early warnings".

## What the history showed

The MacBook's own `load.sqlite` (read-only, Nov 3 12:17Z to Nov 10 13:10Z) has the
CPU floor of minutes in which Elsecall held no grant, in cores of 10:

| Period (UTC) | Floor | Memory-pressure minutes |
| --- | --- | --- |
| Nov 3 18:00 to Nov 7 06:00 | 2.01 | 0 |
| Nov 7 12:00 to Nov 8 18:00 | 3.02 | 0 |
| Nov 8 21:00 to Nov 10 12:00 | 1.15 to 1.32 | rising to every minute |

The floor is the *least* busy idle minute, so outside processes held whole cores
continuously at minute resolution, for days. Spinners are not bursty. The step to
1.16 from Nov 8 21:00 is `fseventsd` at a core over a 0.15-core baseline. What held
two or three cores before cannot be named: no per-process history existed.

On the mini, the largest long-lived consumer is Spotlight's `mds_stores`: 0.69 core
on average over 64 hours, in 45-second samples 0.42 to 0.65. No process on either
machine would warn today.

## Decisions

- **Sampling.** The outside-pressure slice's `ProcessSampler` port and its one `ps`
  listing (setuid, so root daemons are readable; about 20 ms for 1,200 processes),
  every 5 minutes, whether or not the gate is open. The first round after a start
  only sets the CPU baseline. Footprint is used where libproc allows (the service
  user's processes), resident size otherwise; `top -l 1` would read root daemons'
  footprints but costs about a second of system time a call, and before pressure
  starts, resident size and footprint of a leaking daemon are close.
- **Identity, not name.** A process is followed by PID and start time. Builds and
  test runs are many short-lived processes, so none keeps one identity busy for six
  hours; a spinning or leaking daemon does.
- **Own work.** `attribution::outside` excludes the service, grant holders and their
  descendants, this user's processes started during an active grant, the kernel and
  launchd, exactly as blocked states do. On top of that, a process that was ever own
  work stays so until it exits (`own` table): Gradle or Bazel servers, sccache and VM
  processes one grant starts serve later grants that started after them. Root and
  other users' daemons, the motivating case, are unaffected. An Elsecall-granted
  build never accumulates a window.
- **Left behind** (`left_behind`). Remembering own work for life hid strays: two `yes`
  processes a run left on the mini each spun 0.9 cores for 24 hours without a warning.
  What tells a stray from a build server is what it does while no grant holds the
  member's capacity, so rounds record whether that was so since the round before
  (`grant_free_rounds`), and keep the CPU candidates that were own work once apart
  from outside ones (`left_behind`). One of those warns when it spins by the same
  thresholds and also did so in at least three rounds without a grant, and 90% of
  them. The window holds only rounds from after it stopped being own work, so it fills
  in about five and a half hours. Three rounds, because one or two can be the end of
  what a cancelled run asked a server for. The scheduler says when a grant last held
  capacity: over 31 days on the mini, no grant was active at the moment of 69% of the
  rounds, but only 52% had none since the round before, so asking at the moment of the
  round would take a server that short runs keep busy for a stray. 95% of the 6-hour
  windows and 99.5% of the 12-hour ones had three such rounds. Runs placed with
  another member do not count, as they use nothing here. What was told is kept
  (`verdicts`) until the process exits. A stray stays one until it rests in two of
  three such rounds in a row: then it was a build server after all, and only rounds
  after that count towards telling again. Working it out from the kept rounds each
  time would let a warning come back when they expire, so a verdict also carries the
  latest rest: pauses can be more than 12 hours apart. If the clock goes back after a
  process rested, rounds count towards telling again only once it has caught up. A
  round more than seven and a half minutes after the one before does not count as free
  of grants, as a spinner looks idle over a sleep; rounds are otherwise on time to
  within a tenth of a second. A grant can start a server and end between two rounds,
  so the scheduler also says when ended grants were active, and what started then is
  own work once too. Two rare ones are missed: one that ended before a service restart
  and started something since the last round before it, and one during which the clock
  went back by more than it lasted. Growing and oversized never apply: a resting
  server keeps its memory.
- **Continuity.** `since` is clamped to the process's start, so peers never see a
  concern that predates its process. A warning that holds again within an hour of
  ending continues its episode, so a one-round lapse (a collection, noise) does not
  split it. Warnings shown live beside the sample that listed their processes, so
  none outlives its process: a start shows none until it has sampled, its first
  (baseline) sample keeps the warnings the store left open only for processes it
  still lists by PID and start time and only if they held within the hour, until
  the next round judges them, and ends the rest, which after a reboot is all of
  them. A failed sample or round clears what is shown. Rounds are judged up to the
  current one, never past it, and pruning deletes rounds ahead of the clock, so a
  clock that went back cannot judge processes from rounds still ahead of it.
- **Thresholds** (`trend`): spinning is a 6-hour mean of 0.8 cores or more with 90% of
  rounds at half a core or more. 0.8 leaves room for a full-core spinner squeezed by
  heavy work; the 90% floor rejects bursts and Spotlight-like churn. A spinner the
  last three rounds (15 minutes) saw below half a core has stopped, where the mean
  and the 90% floor take up to 40 minutes to notice; a round or two below is a
  squeeze, and a spinner squeezed longer continues its episode when it spins again
  within the hour. Growing is at
  least 1 GiB and 25% over 6 hours, to at least the larger of 2 GiB and 5% of
  physical memory, with each quarter's median above the last, which a one-off load
  step does not give. Oversized is a quarter of physical memory in every round of an
  hour, and replaces growing for the same process. A window is judged only when its
  rounds reach back to its start and at least 80% of them were taken.
- **Old copies** (`copies`) catch what no single process shows. On the mini, three
  simulators booted 3 to 10 days earlier held 12.3 GB, 19% of its memory, in 319
  processes, each far below any threshold here. Process families under launchd are
  grouped by name; only those up for a day or more count, as today's are probably in
  use. Apple's own services are left out: launchd runs one for each Safari tab, so old
  tabs would count as copies. So are other users' processes, whose resident sizes would
  add shared pages up hundreds of times. A warning follows the name, not the oldest
  copy, so it goes on when that one quits. Of the other names with several old families there, the largest held
  2% of the memory, so the 15% threshold has room on both sides. Half the simulators
  there were remembered as own work, because a granted run had been active when they
  booted, so this concern ignores that memory: what a run left a day ago serves no run.
  It stays generic: nothing knows what a simulator is.
- **Storage** (`trend_store`, `outside-processes.sqlite`): rounds of candidates (a
  quarter core or 256 MiB; of processes left behind, a quarter core) and whether each
  round was free of grants, for 12 hours, so a restart does not restart a window, and
  warnings keyed by concern, process identity and onset, ended at the last round
  that saw them, for 30 days. Names, PIDs and start times only.
- **Surface.** `PeerStatus.outside_warnings`, lifted to `members[].outside_warnings`
  in `elsecall fleet` and `FleetBuilds.outside_warnings` for doctor, whose
  `next_step` uses `remedy::warning_step` when nothing more urgent applies. The local
  `GET /v1/outside-pressure` adds `warnings`. Peers read both leniently, so a later
  concern is dropped rather than failing a status.
- **Reports.** The report-findings slice's member route,
  `POST /peer/v1/report/outside`, answers `reporting::outside::OutsideHistory`; this
  slice adds `warnings` beside its blocked `episodes`. `bounded` holds another
  member's warnings to believable names, finite measures and times in order within
  the period (a minute of clock difference allowed), the 200 latest. Members'
  `outside_warnings` in the report carry how long each had held; findings
  `outside_process_spinning` and `outside_process_growing` name the process and use
  the same remedy wording as blocked findings (`remedy::act`). `definitions` is 7.
- **Remedy.** Elsecall never stops anything. The wording reuses the blocked state's
  restart advice: `sudo kill PID` for root and other users' processes after checking
  the PID still names them, `kill PID` for this user's, closing apps or rebooting for
  processes whose restart ends the session.

## Not in this slice

- Root daemons' footprints through `top`, at a slower cadence than CPU.
- Naming which of Elsecall's lost runs left an outside process behind.
