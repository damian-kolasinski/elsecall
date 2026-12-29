//! Early warnings from the real watcher, trend rules and store, with a fake
//! process table at the system boundary.
use super::{
    attribution::OwnWork,
    remedy,
    sampling::{Memory, Owner, ProcessSampler, ProcessUse},
    trend::INTERVAL,
    warning::{Concern, Warning},
    watcher::{WarningReport, Watcher},
};
use elsecall_contract::failure::Result;
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use std::{
    cell::Cell,
    ops::Range,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

const START: u64 = 1_794_000_000;
const SERVICE: u32 = 500;
const GIB: u64 = 1 << 30;
const PHYSICAL: u64 = 64 * GIB;
const HOUR: u64 = 3600;

/// A process that burns CPU at a fixed rate and grows at a fixed rate while it
/// lives, in seconds after START.
struct Process {
    pid: u32,
    parent: u32,
    name: &'static str,
    owner: Owner,
    lives: Range<u64>,
    cores: f64,
    memory: u64,
    growth_per_hour: u64,
    /// When its memory briefly reads as nothing, as through a collection.
    dip: Range<u64>,
    /// From when it burns CPU at another rate, and that rate.
    calms: Option<(u64, f64)>,
}

#[derive(Default)]
struct Machine {
    now: Mutex<u64>,
    processes: Mutex<Vec<Process>>,
}
impl Machine {
    fn add(&self, process: Process) {
        self.processes.lock().unwrap().push(process);
    }

    /// Ends the process `pid` that runs now, at `at`.
    fn exit(&self, pid: u32, at: u64) {
        for process in self.processes.lock().unwrap().iter_mut() {
            if process.pid == pid && process.lives.contains(&at) {
                process.lives.end = at;
            }
        }
    }

    /// Every process ends at `at`, and from a minute later the machine runs
    /// launchd, WindowServer and the service again, each a new process.
    fn reboot(&self, at: u64) {
        for process in self.processes.lock().unwrap().iter_mut() {
            process.lives.end = process.lives.end.min(at);
        }
        let booted = at + 60..u64::MAX;
        self.add(Process {
            lives: booted.clone(),
            ..daemon(1, "launchd", 0.0, 0, 0)
        });
        self.add(Process {
            lives: booted.clone(),
            ..daemon(700, "WindowServer", 0.3, GIB, 0)
        });
        self.add(Process {
            owner: Owner::ThisUser,
            lives: booted,
            ..daemon(SERVICE, "elsecall", 0.01, 64 << 20, 0)
        });
    }
}
impl ProcessSampler for Machine {
    fn sample(&self) -> Result<Vec<ProcessUse>> {
        let now = *self.now.lock().unwrap();
        Ok(self
            .processes
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.lives.contains(&now))
            .map(|p| {
                let alive = (now - p.lives.start) as f64;
                ProcessUse {
                    pid: p.pid,
                    parent: p.parent,
                    started: Timestamp::from_millis((START + p.lives.start) * 1000),
                    name: p.name.into(),
                    owner: p.owner,
                    memory: Memory {
                        resident_bytes: if p.dip.contains(&now) {
                            0
                        } else {
                            p.memory + (p.growth_per_hour as f64 * alive / 3600.0) as u64
                        },
                        footprint_bytes: None,
                    },
                    cpu_time: Duration::from_secs_f64(match p.calms {
                        Some((from, cores)) if now > from => {
                            (from - p.lives.start) as f64 * p.cores + (now - from) as f64 * cores
                        }
                        _ => alive * p.cores,
                    }),
                }
            })
            .collect())
    }
}

fn daemon(pid: u32, name: &'static str, cores: f64, memory: u64, growth_per_hour: u64) -> Process {
    Process {
        pid,
        parent: 1,
        name,
        owner: Owner::Root,
        // Up since two days before START, and still running.
        lives: 0..u64::MAX,
        cores,
        memory,
        growth_per_hour,
        dip: 0..0,
        calms: None,
    }
}

/// An ordinary machine: launchd, a calm WindowServer and the service.
fn machine() -> Arc<Machine> {
    let machine = Arc::new(Machine::default());
    *machine.now.lock().unwrap() = 2 * 24 * HOUR;
    machine.add(daemon(1, "launchd", 0.0, 0, 0));
    machine.add(daemon(700, "WindowServer", 0.3, GIB, 0));
    machine.add(Process {
        owner: Owner::ThisUser,
        ..daemon(SERVICE, "elsecall", 0.01, 64 << 20, 0)
    });
    machine
}

/// An active grant: its holder and when it started, in seconds after START.
#[derive(Clone, Copy)]
struct Grant {
    holder: u32,
    since: u64,
}

struct Member {
    machine: Arc<Machine>,
    watcher: Watcher,
    path: PathBuf,
    /// When a grant last held this member's capacity, in seconds after START.
    last_grant: Cell<Option<u64>>,
    /// When a grant too short for any round to see was active.
    unseen_grant: Cell<Option<(u64, u64)>>,
    _dir: Arc<tempfile::TempDir>,
}
impl Member {
    fn new(machine: Arc<Machine>) -> Self {
        let dir = Arc::new(tempfile::tempdir().unwrap());
        let path = dir.path().join("outside-processes.sqlite");
        Self {
            watcher: Watcher::open(&path, machine.clone(), PHYSICAL).unwrap(),
            machine,
            path,
            last_grant: Cell::new(None),
            unseen_grant: Cell::new(None),
            _dir: dir,
        }
    }

    /// The service restarted: a new watcher over the same history.
    fn restarted(self) -> Self {
        Self {
            watcher: Watcher::open(&self.path, self.machine.clone(), PHYSICAL).unwrap(),
            ..self
        }
    }

    fn now(&self) -> u64 {
        *self.machine.now.lock().unwrap()
    }

    /// Takes a round every interval from the next one through `until`, in
    /// seconds after START.
    fn run(&self, until: u64, grant: Option<Grant>) {
        let step = INTERVAL.as_secs();
        let at_time = at;
        let mut at = self.now() + step;
        while at <= until {
            *self.machine.now.lock().unwrap() = at;
            if grant.is_some() {
                self.last_grant.set(Some(at));
            }
            let mut roots: Vec<u32> = grant.iter().map(|g| g.holder).collect();
            roots.push(SERVICE);
            self.watcher.watch(
                Timestamp::from_millis((START + at) * 1000),
                &OwnWork {
                    roots,
                    granted_since: grant.map(|g| Timestamp::from_millis((START + g.since) * 1000)),
                    ended_grants: self
                        .unseen_grant
                        .get()
                        .map(|(from, until)| at_time(from)..=at_time(until))
                        .into_iter()
                        .collect(),
                    last_local_grant: self
                        .last_grant
                        .get()
                        .map(|last| Timestamp::from_millis((START + last) * 1000)),
                },
            );
            at += step;
        }
    }

    /// As [`Self::run`], with a short grant between any two rounds, over by the
    /// time the second is taken.
    fn run_between_short_grants(&self, until: u64) {
        let step = INTERVAL.as_secs();
        while self.now() + step <= until {
            let next = self.now() + step;
            self.last_grant.set(Some(next - 60));
            self.run(next, None);
        }
    }

    fn warnings(&self) -> Vec<(&'static str, String)> {
        self.watcher
            .warnings()
            .iter()
            .map(|w| (w.concern.kind(), w.process.clone()))
            .collect()
    }
}

fn at(seconds: u64) -> Timestamp {
    Timestamp::from_millis((START + seconds) * 1000)
}

#[test]
fn a_daemon_spinning_a_core_for_six_hours_warns_and_clears_when_restarted() {
    let machine = machine();
    machine.add(daemon(412, "fseventsd", 1.0, 100 << 20, 0));
    let member = Member::new(machine.clone());
    let begin = member.now();
    member.run(begin + 5 * HOUR, None);
    assert_eq!(member.warnings(), [], "five hours are not enough");
    // The first round only set the baseline, so six hours of rates need one
    // more interval.
    member.run(begin + 6 * HOUR + INTERVAL.as_secs(), None);
    assert_eq!(member.warnings(), [("spinning", "fseventsd".to_owned())]);
    let warning = member.watcher.warnings().remove(0);
    assert_eq!(warning.since, at(begin + INTERVAL.as_secs()));
    assert_eq!(warning.concern, Concern::Spinning { cpu_cores: 1.0 });

    // A restart keeps the history and the onset. It shows nothing before its
    // first sample; that sample still lists the process, so the warning shows
    // again from the baseline round, and the round after confirms it.
    let member = member.restarted();
    assert_eq!(member.watcher.warnings(), []);
    member.run(member.now() + INTERVAL.as_secs(), None);
    assert_eq!(member.watcher.warnings(), [warning]);
    member.run(member.now() + INTERVAL.as_secs(), None);
    assert_eq!(
        member.watcher.warnings()[0].since,
        at(begin + INTERVAL.as_secs())
    );

    // The operator restarts it: the new process is not spinning, and the
    // warning ends at the last round that saw the old one.
    let killed = member.now() + 1;
    for process in machine.processes.lock().unwrap().iter_mut() {
        if process.pid == 412 {
            process.lives = 0..killed;
        }
    }
    machine.add(Process {
        lives: killed..u64::MAX,
        ..daemon(412, "fseventsd", 0.001, 8 << 20, 0)
    });
    member.run(member.now() + 2 * INTERVAL.as_secs(), None);
    assert_eq!(member.warnings(), []);
    let episodes = member.watcher.between(at(0), at(member.now())).unwrap();
    assert_eq!(episodes.len(), 1);
    assert_eq!(episodes[0].until, Some(at(killed - 1)));
}

/// A member that warns about `audiomxd`, pid 704, which has spun 0.83 cores
/// for six hours, and the warning.
fn spinning_audiomxd() -> (Arc<Machine>, Member, Warning) {
    let machine = machine();
    machine.add(daemon(704, "audiomxd", 0.83, 40 << 20, 0));
    let member = Member::new(machine.clone());
    member.run(member.now() + 6 * HOUR + INTERVAL.as_secs(), None);
    let warnings = member.watcher.warnings();
    assert_eq!(member.warnings(), [("spinning", "audiomxd".to_owned())]);
    (machine, member, warnings[0].clone())
}

#[test]
fn a_spinning_warning_ends_with_its_process() {
    // It exits: the next round ends the warning, at the last round that saw
    // it.
    let (machine, member, warning) = spinning_audiomxd();
    machine.exit(704, member.now() + 1);
    member.run(member.now() + INTERVAL.as_secs(), None);
    assert_eq!(member.warnings(), []);
    let episodes = member.watcher.between(at(0), at(member.now())).unwrap();
    assert_eq!(episodes.len(), 1);
    assert_eq!(episodes[0].until, Some(warning.observed_at));

    // Its PID goes to a new process that spins just the same: that is another
    // process, too young to warn about, so the warning ends all the same.
    let (machine, member, _) = spinning_audiomxd();
    let replaced = member.now() + 1;
    machine.exit(704, replaced);
    machine.add(Process {
        lives: replaced..u64::MAX,
        ..daemon(704, "audiomxd", 0.83, 40 << 20, 0)
    });
    member.run(member.now() + INTERVAL.as_secs(), None);
    assert_eq!(member.warnings(), []);
}

#[test]
fn a_spinning_warning_ends_once_the_process_calms_down() {
    // Still a candidate at 0.4 cores, and the six-hour window passes for
    // another half hour; three rounds below half a core end the warning.
    let (machine, member, _) = spinning_audiomxd();
    let calmed = member.now() + 1;
    for process in machine.processes.lock().unwrap().iter_mut() {
        if process.pid == 704 {
            process.calms = Some((calmed, 0.4));
        }
    }
    member.run(member.now() + 2 * INTERVAL.as_secs(), None);
    assert_eq!(member.warnings(), [("spinning", "audiomxd".to_owned())]);
    member.run(member.now() + INTERVAL.as_secs(), None);
    assert_eq!(member.warnings(), []);
}

#[test]
fn a_reboot_ends_every_warning_before_the_service_judges_again() {
    let (machine, member, warning) = spinning_audiomxd();
    // The member reboots; Core Audio starts a new, idle audiomxd, and the
    // service comes back fifteen minutes later over the same history.
    let down = member.now() + 60;
    machine.reboot(down);
    machine.add(Process {
        lives: down + 90..u64::MAX,
        ..daemon(812, "audiomxd", 0.0, 30 << 20, 0)
    });
    *machine.now.lock().unwrap() = down + 15 * 60;
    let member = member.restarted();
    assert_eq!(member.watcher.warnings(), [], "nothing before a sample");
    // The baseline sample lists none of the old processes: the warning ends
    // at once, at the last round before the reboot.
    member.run(member.now() + INTERVAL.as_secs(), None);
    assert_eq!(member.watcher.warnings(), []);
    let episodes = member.watcher.between(at(0), at(member.now())).unwrap();
    assert_eq!(episodes.len(), 1);
    assert_eq!(episodes[0].until, Some(warning.observed_at));
    // A restart after that has nothing left open to show.
    let member = member.restarted();
    member.run(member.now() + 2 * INTERVAL.as_secs(), None);
    assert_eq!(member.watcher.warnings(), []);
}

#[test]
fn a_clock_that_went_back_judges_no_rounds_ahead_of_it() {
    let (machine, member, _) = spinning_audiomxd();
    // The member reboots and comes back with its clock an hour behind the
    // rounds before the reboot, which still list audiomxd.
    let back = member.now() - HOUR;
    machine.reboot(back);
    *machine.now.lock().unwrap() = back + 15 * 60;
    let member = member.restarted();
    // The baseline round, then a judged one: the rounds ahead of the clock
    // would make the old audiomxd the latest process seen.
    member.run(member.now() + 2 * INTERVAL.as_secs(), None);
    assert_eq!(member.watcher.warnings(), []);
}

#[test]
fn a_long_build_under_an_elsecall_grant_never_warns() {
    // The grant's holder, and below it a build that keeps four cores busy and
    // grows for eight hours, and a simulator the build started that launchd
    // adopted.
    let build = || {
        let machine = machine();
        let begin = machine.now.lock().unwrap().to_owned();
        machine.add(Process {
            owner: Owner::ThisUser,
            lives: begin..u64::MAX,
            ..daemon(900, "elsecall", 0.0, 32 << 20, 0)
        });
        machine.add(Process {
            parent: 900,
            owner: Owner::ThisUser,
            lives: begin + 1..u64::MAX,
            ..daemon(901, "xcodebuild", 4.0, 3 * GIB, GIB / 2)
        });
        machine.add(Process {
            owner: Owner::ThisUser,
            lives: begin + 60..u64::MAX,
            ..daemon(902, "launchd_sim", 1.0, GIB, 0)
        });
        (Member::new(machine), begin)
    };
    let (granted, begin) = build();
    granted.run(
        begin + 8 * HOUR,
        Some(Grant {
            holder: 900,
            since: begin,
        }),
    );
    assert_eq!(granted.warnings(), []);
    // The same work outside any grant is outside, and warns.
    let (outside, begin) = build();
    outside.run(begin + 8 * HOUR, None);
    assert_eq!(
        outside.warnings(),
        [
            ("spinning", "xcodebuild".to_owned()),
            ("growing", "xcodebuild".to_owned()),
            ("spinning", "launchd_sim".to_owned()),
        ]
    );
}

#[test]
fn a_build_daemon_a_grant_started_stays_elsecall_work_in_later_grants() {
    // A build server a granted build starts and launchd adopts, kept busy by
    // back-to-back grants for nine hours.
    let gradle = |first_grant: bool| {
        let machine = machine();
        let begin = machine.now.lock().unwrap().to_owned();
        machine.add(Process {
            owner: Owner::ThisUser,
            lives: begin + 60..u64::MAX,
            ..daemon(950, "java", 1.0, 2 * GIB, 0)
        });
        let member = Member::new(machine);
        let grant = |holder, since| Some(Grant { holder, since });
        // Without the first grant the operator started it: outside.
        member.run(
            begin + HOUR,
            if first_grant { grant(900, begin) } else { None },
        );
        member.run(begin + 9 * HOUR, grant(901, begin + HOUR));
        member.warnings()
    };
    assert_eq!(gradle(true), []);
    assert_eq!(gradle(false), [("spinning", "java".to_owned())]);
}

/// A member where a run granted for an hour started `process`, which launchd
/// adopted, and the time the run ended.
fn left_behind(process: Process) -> (Arc<Machine>, Member, u64) {
    let machine = machine();
    let begin = machine.now.lock().unwrap().to_owned();
    machine.add(Process {
        owner: Owner::ThisUser,
        lives: begin + 60..u64::MAX,
        ..process
    });
    let member = Member::new(machine.clone());
    let grant = Grant {
        holder: 900,
        since: begin,
    };
    member.run(begin + HOUR, Some(grant));
    (machine, member, begin + HOUR)
}

#[test]
fn a_spinner_a_granted_run_left_behind_warns_until_it_exits() {
    let (machine, member, ended) = left_behind(daemon(960, "yes", 0.9, 1 << 20, 0));
    member.run(ended + 5 * HOUR, None);
    assert_eq!(member.warnings(), [], "five hours are not enough");
    member.run(ended + 6 * HOUR, None);
    assert_eq!(member.warnings(), [("spinning", "yes".to_owned())]);
    let warning = member.watcher.warnings().remove(0);
    assert_eq!((warning.pid, warning.owner), (960, Owner::ThisUser));

    // Grants without a pause for longer than rounds are kept, and a service
    // restart among them, leave no round to tell it from a build server by: what
    // was told stands.
    let grant = Grant {
        holder: 901,
        since: member.now(),
    };
    member.run(member.now() + 7 * HOUR, Some(grant));
    let member = member.restarted();
    member.run(member.now() + 7 * HOUR, Some(grant));
    assert_eq!(member.warnings(), [("spinning", "yes".to_owned())]);
    assert_eq!(member.watcher.warnings()[0].since, warning.since);

    machine.exit(960, member.now() + 1);
    member.run(member.now() + INTERVAL.as_secs(), Some(grant));
    assert_eq!(member.warnings(), []);
}

#[test]
fn a_stray_is_still_known_after_the_service_was_down_for_over_an_hour() {
    let (machine, member, ended) = left_behind(daemon(960, "yes", 0.9, 1 << 20, 0));
    member.run(ended + 6 * HOUR, None);
    // Grants without a pause from here on: rounds that could tell are long gone.
    let grant = Some(Grant {
        holder: 901,
        since: member.now(),
    });
    member.run(member.now() + 13 * HOUR, grant);
    assert_eq!(member.warnings(), [("spinning", "yes".to_owned())]);
    *machine.now.lock().unwrap() += 65 * 60;
    let member = member.restarted();
    member.run(member.now() + INTERVAL.as_secs(), grant);
    assert_eq!(member.warnings(), [], "it ended while the service was down");
    member.run(member.now() + INTERVAL.as_secs(), grant);
    assert_eq!(member.warnings(), [("spinning", "yes".to_owned())]);
}

#[test]
fn a_spinner_left_behind_on_a_busy_member_warns_once_grants_pause() {
    let (_, member, ended) = left_behind(daemon(960, "yes", 0.9, 1 << 20, 0));
    // Short runs one after another, none active when a round is taken: a build
    // server they share would be as busy.
    member.run_between_short_grants(ended + 9 * HOUR);
    assert_eq!(member.warnings(), []);
    // Fifteen minutes without one, and it still spins.
    member.run(member.now() + 2 * INTERVAL.as_secs(), None);
    assert_eq!(member.warnings(), []);
    member.run(member.now() + INTERVAL.as_secs(), None);
    assert_eq!(member.warnings(), [("spinning", "yes".to_owned())]);
}

#[test]
fn what_a_grant_shorter_than_a_round_left_behind_is_no_outside_process() {
    // The grant starts a build server and a VM that holds a third of the memory, and
    // is over before the next round. Short grants keep the server busy after that.
    let machine = machine();
    let begin = machine.now.lock().unwrap().to_owned();
    let started = |process| Process {
        owner: Owner::ThisUser,
        lives: begin + HOUR + 90..u64::MAX,
        ..process
    };
    machine.add(started(daemon(950, "java", 1.0, 2 * GIB, 0)));
    machine.add(started(daemon(970, "vm", 0.0, 21 * GIB, 0)));
    let member = Member::new(machine);
    member.run(begin + HOUR, None);
    member
        .unseen_grant
        .set(Some((begin + HOUR + 60, begin + HOUR + 240)));
    member.run_between_short_grants(begin + 10 * HOUR);
    assert_eq!(member.warnings(), []);
}

#[test]
fn a_build_server_that_rests_between_grants_never_warns() {
    let (machine, member, ended) = left_behind(daemon(950, "java", 1.0, 2 * GIB, 0));
    member.run_between_short_grants(ended + 9 * HOUR);
    let rests = member.now() + 1;
    for process in machine.processes.lock().unwrap().iter_mut() {
        if process.pid == 950 {
            process.calms = Some((rests, 0.0));
        }
    }
    for _ in 0..12 {
        member.run(member.now() + INTERVAL.as_secs(), None);
        assert_eq!(member.warnings(), []);
    }
}

#[test]
fn memory_a_granted_run_left_held_does_not_warn() {
    // A VM that later grants reuse holds a third of the memory, and grows.
    let (_, member, ended) = left_behind(daemon(970, "vm", 0.0, 21 * GIB, GIB));
    member.run(ended + 8 * HOUR, None);
    assert_eq!(member.warnings(), []);
}

#[test]
fn growth_that_lapses_for_a_round_continues_its_warning() {
    let machine = machine();
    let begin = machine.now.lock().unwrap().to_owned();
    machine.add(Process {
        lives: begin - HOUR..u64::MAX,
        ..daemon(412, "fseventsd", 0.0, 3 * GIB, GIB)
    });
    let member = Member::new(machine.clone());
    member.run(begin + 6 * HOUR + INTERVAL.as_secs(), None);
    let raised = member.watcher.warnings();
    assert_eq!(member.warnings(), [("growing", "fseventsd".to_owned())]);
    // One sample sees it shrunk, as through a collection: the warning lapses…
    let next = member.now() + INTERVAL.as_secs();
    machine.processes.lock().unwrap().last_mut().unwrap().dip = next..next + 1;
    member.run(next, None);
    assert_eq!(member.warnings(), []);
    // …and continues, with its onset, when the next sample shows it again.
    member.run(next + INTERVAL.as_secs(), None);
    assert_eq!(member.watcher.warnings()[0].since, raised[0].since);
    let episodes = member.watcher.between(at(0), at(member.now())).unwrap();
    assert_eq!(episodes.len(), 1, "{episodes:#?}");
    assert_eq!(episodes[0].until, None);
}

#[test]
fn a_short_burst_does_not_warn() {
    let machine = machine();
    let begin = machine.now.lock().unwrap().to_owned();
    // An outside build: four cores for forty minutes, then gone.
    machine.add(Process {
        owner: Owner::ThisUser,
        lives: begin + 2 * HOUR..begin + 2 * HOUR + 40 * 60,
        ..daemon(1200, "swift-frontend", 4.0, 2 * GIB, 0)
    });
    // Spotlight: about half a core, all day.
    machine.add(Process {
        owner: Owner::OtherUser,
        ..daemon(822, "mds_stores", 0.55, GIB, 0)
    });
    let member = Member::new(machine);
    member.run(begin + 8 * HOUR, None);
    assert_eq!(member.warnings(), []);
}

#[test]
fn steady_growth_warns_and_a_steady_large_app_does_not() {
    let machine = machine();
    let begin = machine.now.lock().unwrap().to_owned();
    // A leaking daemon, up for an hour: 3 GB, growing a gigabyte an hour.
    machine.add(Process {
        lives: begin - HOUR..u64::MAX,
        ..daemon(412, "fseventsd", 0.0, 3 * GIB, GIB)
    });
    machine.add(Process {
        owner: Owner::ThisUser,
        ..daemon(1300, "Xcode", 0.1, 8 * GIB, 0)
    });
    let member = Member::new(machine);
    member.run(begin + 6 * HOUR + INTERVAL.as_secs(), None);
    let warnings = member.watcher.warnings();
    assert_eq!(member.warnings(), [("growing", "fseventsd".to_owned())]);
    let Concern::Growing {
        memory_bytes,
        growth_bytes_per_hour,
    } = warnings[0].concern
    else {
        unreachable!()
    };
    assert!(memory_bytes > 9 * GIB, "{memory_bytes}");
    assert!(
        growth_bytes_per_hour.abs_diff(GIB) < GIB / 50,
        "{growth_bytes_per_hour}"
    );
    // Once it holds a quarter of memory for an hour, it is oversized instead.
    member.run(begin + 15 * HOUR, None);
    assert_eq!(member.warnings(), [("oversized", "fseventsd".to_owned())]);
}

#[test]
fn old_copies_of_one_name_warn_together_until_enough_of_them_quit() {
    let machine = machine();
    let begin = 2 * 24 * HOUR;
    // Three simulators from the last two days, each a tree of processes too small
    // to stand out: 12 GiB between them. A granted run started the last one.
    for (n, booted) in [0, 10 * HOUR, 20 * HOUR].into_iter().enumerate() {
        let first = 1_000 + 100 * n as u32;
        for pid in first..first + 16 {
            machine.add(Process {
                owner: Owner::ThisUser,
                parent: if pid == first { 1 } else { first },
                lives: booted..u64::MAX,
                ..daemon(
                    pid,
                    if pid == first { "simulator" } else { "app" },
                    0.0,
                    GIB / 4,
                    0,
                )
            });
        }
    }
    let member = Member::new(machine.clone());
    let grant = Grant {
        holder: 999,
        since: 19 * HOUR,
    };
    member.run(begin + 30 * 60, Some(grant));
    assert_eq!(member.warnings(), [], "an hour has to pass");
    member.run(begin + HOUR + INTERVAL.as_secs(), None);
    assert_eq!(member.warnings(), [("old_copies", "simulator".to_owned())]);
    let warning = member.watcher.warnings().remove(0);
    let Concern::OldCopies {
        copies,
        memory_bytes,
        share_of_memory,
    } = warning.concern
    else {
        panic!("{warning:?}");
    };
    assert_eq!((copies, memory_bytes / GIB, share_of_memory), (3, 12, 0.19));
    assert_eq!((warning.pid, warning.started), (1_000, at(0)));
    assert_eq!(
        remedy::warning_step("mini", &warning, at(begin + HOUR)),
        "3 copies of simulator have run on mini for a day or more, the oldest for 2 d 1 h (pid 1000, this user), \
         and together hold 12.0 GB of memory, 19% of the machine's, which Elsecall cannot give to work. \
         mini still admits work. Elsecall never stops outside processes: quit the ones nobody uses any more; \
         `ps -axo pid,etime,comm` on mini lists each with its age."
    );
    // One quits and another comes of age: the same warning goes on, now naming the
    // oldest that is left, and never from before that one started.
    let quit = |first: u32| {
        for pid in first..first + 16 {
            machine.exit(pid, member.now() + 1);
        }
    };
    machine.add(Process {
        owner: Owner::ThisUser,
        lives: 30 * HOUR..u64::MAX,
        ..daemon(1_300, "simulator", 0.0, 4 * GIB, 0)
    });
    member.run(begin + 7 * HOUR, None);
    quit(1_000);
    let member = member.restarted();
    member.run(member.now() + 2 * INTERVAL.as_secs(), None);
    let continued = member.watcher.warnings().remove(0);
    assert_eq!((continued.pid, continued.since), (1_100, warning.since));
    let episodes = member.watcher.between(at(0), at(member.now())).unwrap();
    assert_eq!(episodes.len(), 1, "{episodes:?}");
    // Another quits: the two left hold 8 GiB, an eighth of the memory.
    for pid in 1_100..1_116 {
        machine.exit(pid, member.now() + 1);
    }
    member.run(member.now() + INTERVAL.as_secs(), None);
    assert_eq!(member.warnings(), []);
}

#[test]
fn warning_steps_name_the_process_and_who_can_restart_it() {
    let now = Timestamp::parse_rfc3339("2026-11-10T04:48:00Z").unwrap();
    let warning = |concern| Warning {
        concern,
        process: "fseventsd".into(),
        pid: 412,
        started: Timestamp::parse_rfc3339("2026-09-09T08:00:00Z").unwrap(),
        owner: Owner::Root,
        since: Timestamp::parse_rfc3339("2026-11-08T21:00:00Z").unwrap(),
        observed_at: now,
    };
    assert_eq!(
        remedy::warning_step(
            "macbook-pro",
            &warning(Concern::Spinning { cpu_cores: 1.0 }),
            now
        ),
        "fseventsd (pid 412, root) on macbook-pro has kept about 1.0 cores busy for 1 d 7 h without a break, \
         so Elsecall admits that much less work there. macbook-pro still admits work. \
         Elsecall never stops outside processes: restart it, after checking that `ps -c -o comm= -p 412` on macbook-pro \
         still prints fseventsd, with `sudo kill 412` (launchd restarts the system daemons it manages), or reboot macbook-pro."
    );
    assert_eq!(
        remedy::warning_step(
            "macbook-pro",
            &warning(Concern::Growing {
                memory_bytes: 21 * GIB,
                growth_bytes_per_hour: GIB / 2,
            }),
            now
        ),
        "fseventsd (pid 412, root) on macbook-pro has grown to 21.0 GB of memory, by 512 MB an hour for 1 d 7 h; \
         if it keeps growing, memory pressure will close macbook-pro's admission gate. macbook-pro still admits work. \
         Elsecall never stops outside processes: restart it, after checking that `ps -c -o comm= -p 412` on macbook-pro \
         still prints fseventsd, with `sudo kill 412` (launchd restarts the system daemons it manages), or reboot macbook-pro."
    );
    let mut mine = warning(Concern::Oversized {
        memory_bytes: 18 * GIB,
        share_of_memory: 0.28,
    });
    mine.owner = Owner::ThisUser;
    mine.process = "node".into();
    mine.since = Timestamp::parse_rfc3339("2026-11-10T03:18:00Z").unwrap();
    assert_eq!(
        remedy::warning_step("mini", &mine, now),
        "node (pid 412, this user) on mini has held 18.0 GB of memory, 28% of the machine's, for 1 h 30 min; \
         a little more and memory pressure closes mini's admission gate. mini still admits work. \
         Elsecall never stops outside processes: quit it, or, after checking that `ps -c -o comm= -p 412` on mini \
         still prints node, run `kill 412` if it does not respond."
    );
}
