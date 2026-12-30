//! The adapter against a scripted `t3`, which answers exactly the questions given
//! and refuses every other.
use super::{
    command::{Shown, at_rest, named},
    *,
};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, time::Instant};

const ACME: &str = "c8b398ec-d075-416f-a1d9-d7be6400713f";
const SITE: &str = "d4279e20-5251-43c0-bec1-53ee68b9f57f";
const NONE: &str = "No T3 Code project matches '/w'. Pass a project id or a path.";

struct Script {
    dir: tempfile::TempDir,
    cases: String,
}
impl Script {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            cases: String::new(),
        }
    }
    fn home(&self) -> &Path {
        self.dir.path()
    }
    fn case(mut self, question: &str, does: &str) -> Self {
        self.cases += &format!("\"{question}\") {does} ;;\n");
        self
    }
    /// The project whose folder contains `path`, or none.
    fn contains(self, path: &str, answer: Result<Value, &str>) -> Self {
        self.lists("hidden", path, answer)
    }
    /// The projects `path` stands for when git may be asked.
    fn stands_for(self, path: &str, answer: Result<Value, &str>) -> Self {
        self.lists("git", path, answer)
    }
    fn lists(self, git: &str, project: &str, answer: Result<Value, &str>) -> Self {
        self.case(
            &format!("{git} thread list --project {project} --json"),
            &said(answer),
        )
    }
    fn shows(self, id: &str, answer: Result<Value, &str>) -> Self {
        let answer = answer.map(|thread| json!({ "thread": thread, "messages": [] }));
        self.case(
            &format!("git thread show {id} --json --messages 0"),
            &said(answer),
        )
    }
    fn t3(&self) -> T3Code {
        let program = self.home().join("t3");
        let script = format!(
            "#!/bin/sh\ncase \"$PATH\" in '{}') git=hidden ;; *) git=git ;; esac\n\
             echo asked >> '{}'\ncase \"$git $*\" in\n{}*) echo \"unexpected: $git $*\" >&2; exit 3 ;;\nesac\n",
            self.home().display(),
            self.home().join("asked").display(),
            self.cases
        );
        fs::write(&program, script).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        T3Code::new(self.home(), Some(&program), None)
    }
    fn asked(&self) -> usize {
        let asked = fs::read_to_string(self.home().join("asked")).unwrap_or_default();
        asked.lines().count()
    }
}
fn said(answer: Result<Value, &str>) -> String {
    match answer {
        Ok(answer) => format!("echo '{answer}'"),
        Err(refusal) => format!("echo \"{refusal}\" >&2; exit 1"),
    }
}

fn listed(id: &str, project: &str, settled: bool) -> Value {
    let settled_at = settled.then(Timestamp::now);
    json!({
        "settledAt": serde_json::to_value(settled_at).unwrap(),
        "threadId": id, "projectId": project, "settled": settled, "status": "completed",
        "updatedAt": serde_json::to_value(Timestamp::now()).unwrap(), "title": "private",
    })
}
fn shown(settled: bool, worktree: Option<&str>, waits_on: &[&str]) -> Value {
    let tasks: Vec<_> = waits_on
        .iter()
        .map(|id| json!({ "taskId": "t", "kind": "subagent", "childThreadId": id }))
        .collect();
    json!({
        "settled": settled, "status": "completed", "worktreePath": worktree,
        "pendingBackgroundTasks": tasks,
    })
}
fn at(path: &str) -> Place {
    Place::of(Path::new(path))
}
fn repository(main: &str, worktrees: &[&str]) -> Checkouts {
    Checkouts {
        main: Some(at(main)),
        worktrees: worktrees.iter().map(|path| at(path)).collect(),
    }
}
fn read(t3: &T3Code, repositories: &[Checkouts]) -> Result<Box<dyn Sessions>, Cause> {
    let sessions = t3.read(repositories, &Cancellation::default())?;
    Ok(sessions.expect("installed"))
}

#[test]
fn an_unsettled_thread_is_open_where_it_works() {
    let threads = json!([
        listed("open", ACME, false),
        listed("in-main", ACME, false),
        listed("done", ACME, true),
    ]);
    let script = Script::new()
        .contains("/w/acme", Ok(threads.clone()))
        .contains("/w/one", Err(NONE))
        .contains("/w/two", Err(NONE))
        .stands_for("/w/one", Ok(threads))
        .shows("open", Ok(shown(false, Some("/w/one"), &[])))
        .shows("in-main", Ok(shown(false, None, &[])))
        .shows("done", Ok(shown(true, Some("/w/two"), &[])));
    // One in the main checkout's own folder is no reason to keep a worktree, not
    // even one inside that checkout.
    let checkouts = repository("/w/acme", &["/w/one", "/w/two", "/w/acme/three"]);
    let sessions = read(&script.t3(), &[checkouts]).unwrap();
    for (path, open) in [("/w/one", 1), ("/w/two", 0), ("/w/acme/three", 0)] {
        assert_eq!(sessions.open_in(&at(path)), Ok(open), "{path}");
    }
    assert!(sessions.unanswered().is_empty());
    // However it was settled, it was just now.
    let last = sessions.last_active(&at("/w/two")).unwrap();
    assert!(Timestamp::now().since(last) < Duration::from_secs(60));
    assert_eq!(sessions.last_active(&at("/w/one")), None);
}

#[test]
fn a_thread_that_is_never_shown_only_leaves_its_own_project_in_doubt() {
    // `site` has a thread like any other.
    let script = |thread: Value| {
        let id = thread["threadId"].as_str().unwrap().to_owned();
        let threads = json!([thread]);
        let site = json!([listed("fine", SITE, true)]);
        Script::new()
            .contains("/w/acme", Ok(threads.clone()))
            .contains("/w/one", Err(NONE))
            .stands_for("/w/one", Ok(threads))
            .contains("/w/site", Ok(site.clone()))
            .contains("/w/two", Err(NONE))
            .stands_for("/w/two", Ok(site))
            .shows("fine", Ok(shown(true, Some("/w/two"), &[])))
            .case(
                &format!("git thread show {id} --json --messages 0"),
                "exec /bin/sleep 30",
            )
    };
    let checkouts = [
        repository("/w/acme", &["/w/one"]),
        repository("/w/site", &["/w/two"]),
    ];
    let started = Instant::now();
    let read = |script: Script| {
        let mut t3 = script.t3();
        t3.shown_within = Duration::from_secs(2);
        read(&t3, &checkouts).unwrap()
    };
    // Settled: it was used in any of the worktrees.
    let sessions = read(script(listed("stuck", ACME, true)));
    assert_eq!(sessions.open_in(&at("/w/one")), Ok(0));
    assert!(sessions.last_active(&at("/w/one")).is_some());
    let unanswered = |open| {
        [Unanswered {
            id: "stuck".into(),
            open,
            cause: Cause::TimedOut,
        }]
    };
    assert_eq!(sessions.unanswered(), unanswered(false));
    // Open: it can be open in any of them.
    let sessions = read(script(listed("stuck", ACME, false)));
    assert_eq!(sessions.open_in(&at("/w/one")), Err(Cause::TimedOut));
    assert_eq!(sessions.open_in(&at("/w/two")), Ok(0));
    assert_eq!(sessions.unanswered(), unanswered(true));
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[test]
fn a_settled_thread_counts_until_it_was_settled_not_until_it_last_changed() {
    let settled = Timestamp::from_millis(Timestamp::now().millis() - 3 * 86_400_000);
    let sessions = |settled_at: Option<Value>| {
        let mut done = listed("done", ACME, true);
        match settled_at {
            Some(at) => done["settledAt"] = at,
            None => drop(done.as_object_mut().unwrap().remove("settledAt")),
        }
        let threads = json!([done]);
        let script = Script::new()
            .contains("/w/acme", Ok(threads.clone()))
            .contains("/w/one", Err(NONE))
            .stands_for("/w/one", Ok(threads))
            .shows("done", Ok(shown(true, Some("/w/one"), &[])));
        read(&script.t3(), &[repository("/w/acme", &["/w/one"])]).unwrap()
    };
    let known = sessions(Some(serde_json::to_value(settled).unwrap()));
    assert_eq!(known.last_active(&at("/w/one")), Some(settled));
    // Without that time nothing says that it was not used until its last change.
    for unknown in [sessions(Some(Value::Null)), sessions(None)] {
        assert!(unknown.last_active(&at("/w/one")) > Some(settled));
    }
}

#[test]
fn a_settled_thread_that_is_gone_was_used_nowhere() {
    let threads = json!([listed("done", ACME, true)]);
    let script = Script::new()
        .contains("/w/acme", Ok(threads.clone()))
        .contains("/w/one", Err(NONE))
        .stands_for("/w/one", Ok(threads))
        .shows("done", Err("Thread done is no longer available."));
    let sessions = read(&script.t3(), &[repository("/w/acme", &["/w/one"])]).unwrap();
    assert_eq!(sessions.last_active(&at("/w/one")), None);
}

#[test]
fn a_thread_in_the_folder_of_a_project_that_is_a_worktree_is_found() {
    let several = format!(
        "'/w/one' is in a git worktree shared by several projects: acme ({ACME}), Old (site) \
         ({SITE}). Pass a project id instead."
    );
    let site = json!([listed("pathless", SITE, false), listed("done", SITE, true)]);
    let script = |of_site: Result<Value, &str>| {
        Script::new()
            .contains("/w/acme", Ok(json!([])))
            .contains("/w/one", Err(NONE))
            .stands_for("/w/one", Err(&several))
            .stands_for(ACME, Ok(json!([])))
            .stands_for(SITE, Ok(site.clone()))
            .contains("/w/site", of_site)
            .shows("pathless", Ok(shown(false, None, &[])))
            .shows("done", Ok(shown(true, None, &[])))
    };
    let checkouts = [repository("/w/acme", &["/w/one", "/w/site"])];
    let known = script(Ok(site.clone()));
    let sessions = read(&known.t3(), &checkouts).unwrap();
    assert_eq!(sessions.open_in(&at("/w/site")), Ok(1));
    assert_eq!(sessions.open_in(&at("/w/one")), Ok(0));
    // The same goes for where a settled one worked.
    assert!(sessions.last_active(&at("/w/site")).is_some());
    assert_eq!(sessions.last_active(&at("/w/one")), None);
    // If its folder is nowhere to be found, it may be any of them.
    let lost = script(Err(NONE));
    let sessions = read(&lost.t3(), &checkouts).unwrap();
    for path in ["/w/site", "/w/one"] {
        assert_eq!(sessions.open_in(&at(path)), Err(Cause::NoAnswer), "{path}");
        assert!(sessions.last_active(&at(path)).is_some());
    }
}

#[test]
fn a_projects_folder_can_hold_the_main_checkout_and_a_worktree_beside_it() {
    let threads = json!([listed("pathless", ACME, false)]);
    let script = Script::new()
        .contains("/w/acme/main", Ok(threads.clone()))
        .contains("/w/far", Err(NONE))
        .stands_for("/w/far", Ok(threads.clone()))
        .contains("/w/acme/beside", Ok(threads))
        .shows("pathless", Ok(shown(false, None, &[])));
    let worktrees = ["/w/far", "/w/acme/beside", "/w/acme/main/inside"];
    let sessions = read(&script.t3(), &[repository("/w/acme/main", &worktrees)]).unwrap();
    for (path, open) in worktrees.into_iter().zip([0, 1, 0]) {
        assert_eq!(sessions.open_in(&at(path)), Ok(open), "{path}");
    }
}

#[test]
fn a_subagent_somebody_waits_on_counts_until_it_is_gone() {
    let waiting = |child: Result<Value, &str>| {
        let threads = json!([listed("parent", ACME, false)]);
        Script::new()
            .contains("/w/acme", Ok(threads.clone()))
            .contains("/w/one", Err(NONE))
            .stands_for("/w/one", Ok(threads))
            .shows("parent", Ok(shown(false, None, &["child"])))
            .shows("child", child)
    };
    let checkouts = [repository("/w/acme", &["/w/one"])];
    let open = |script: Script| {
        let sessions = read(&script.t3(), &checkouts)?;
        sessions.open_in(&at("/w/one"))
    };
    assert_eq!(open(waiting(Ok(shown(false, Some("/w/one"), &[])))), Ok(1));
    assert_eq!(open(waiting(Ok(shown(true, Some("/w/one"), &[])))), Ok(0));
    let gone = "Thread child is no longer available. Thread ids belong to one environment.";
    assert_eq!(open(waiting(Err(gone))), Ok(0));
    for other in [
        "The server is restarting.",
        "Thread parent is no longer available.",
    ] {
        assert_eq!(open(waiting(Err(other))), Err(Cause::NoAnswer), "{other}");
    }
}

#[test]
fn its_own_worktrees_without_a_project_cannot_be_told() {
    let script = Script::new();
    let own = script.home().join(".t3/worktrees/acme/one");
    let own = Place::of(&own);
    let own = own.path().to_str().unwrap().to_owned();
    let script = script
        .contains("/w/acme", Err(NONE))
        .contains(&own, Err(NONE))
        .stands_for(&own, Err(NONE));
    let sessions = read(&script.t3(), &[repository("/w/acme", &[&own, "/w/two"])]).unwrap();
    assert_eq!(sessions.open_in(&at(&own)), Err(Cause::NoAnswer));
    assert_eq!(sessions.open_in(&at("/w/two")), Ok(0));
}

#[test]
fn a_thread_settled_long_ago_is_not_asked_about() {
    let mut old = listed("old", ACME, true);
    let long_ago = Timestamp::from_millis(Timestamp::now().millis() - 9 * 86_400_000);
    // Something else about it changed since.
    old["settledAt"] = serde_json::to_value(long_ago).unwrap();
    let threads = json!([old]);
    let script = Script::new()
        .contains("/w/acme", Ok(threads.clone()))
        .contains("/w/one", Err(NONE))
        .stands_for("/w/one", Ok(threads));
    // Showing it would be refused.
    let sessions = read(&script.t3(), &[repository("/w/acme", &["/w/one"])]).unwrap();
    assert_eq!(sessions.last_active(&at("/w/one")), None);
    assert_eq!(script.asked(), 4);
}

#[test]
fn after_the_first_list_that_never_comes_it_is_left_alone() {
    let mut script = Script::new();
    script.cases = "*) /bin/sleep 30 ;;\n".into();
    let mut t3 = script.t3();
    t3.timeout = Duration::from_millis(500);
    let names: Vec<String> = (0..20).map(|i| format!("/w/{i}")).collect();
    let repositories: Vec<_> = names.iter().map(|n| repository(n, &["/w/one"])).collect();
    let started = Instant::now();
    assert_eq!(read(&t3, &repositories).err(), Some(Cause::TimedOut));
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(script.asked() <= AT_ONCE);
}

#[test]
fn without_its_command_only_its_data_shows_that_it_was_used() {
    let dir = tempfile::tempdir().unwrap();
    let t3 = T3Code::new(dir.path(), None, None);
    let nothing = t3.read(&[], &Cancellation::default());
    assert!(nothing.unwrap().is_none());
    for left in ["userdata", "worktrees"] {
        let left = dir.path().join(".t3").join(left);
        fs::create_dir_all(&left).unwrap();
        assert_eq!(read(&t3, &[]).err(), Some(Cause::NoAnswer), "{left:?}");
        fs::remove_dir(left).unwrap();
    }
    // Or that it cannot be told, as on a volume that is not mounted.
    let away = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink("/not/there", away.path().join(".t3")).unwrap();
    let t3 = T3Code::new(away.path(), None, None);
    assert_eq!(read(&t3, &[]).err(), Some(Cause::Unreadable));
    // So does a folder the shell names, whether it is there or not.
    let named = dir.path().join("work-t3");
    let t3 = T3Code::new(dir.path(), None, Some(&named));
    assert_eq!(read(&t3, &[]).err(), Some(Cause::Unreadable));
    fs::create_dir(&named).unwrap();
    assert_eq!(read(&t3, &[]).err(), Some(Cause::NoAnswer));
}

#[test]
fn each_data_folder_is_asked_about_its_own_threads() {
    let script = Script::new();
    let named = script.home().join("work-t3");
    fs::create_dir(&named).unwrap();
    let own = |data: &Path| {
        let worktree = Place::of(&data.join("worktrees/acme/lost"));
        worktree.path().to_str().unwrap().to_owned()
    };
    let (usual_own, named_own) = (own(&script.home().join(".t3")), own(&named));
    // What each of the two servers says.
    let home = script.home().to_owned();
    let either = |named_says: &str, usual_says: &str| {
        format!(
            "case \"$T3CODE_HOME\" in '{}') {named_says} ;; '{}/.t3') {usual_says} ;; esac",
            named.display(),
            home.display(),
        )
    };
    let threads = |id: &str| said(Ok(json!([listed(id, ACME, false)])));
    let none = said(Err(NONE));
    let list = |git: &str, path: &str| format!("{git} thread list --project {path} --json");
    let shows = |id: &str| format!("git thread show {id} --json --messages 0");
    let works = |path: &str| {
        let thread = shown(false, Some(path), &[]);
        said(Ok(json!({ "thread": thread })))
    };
    let mut script = script.case(
        &list("hidden", "/w/acme"),
        &either(&threads("theirs"), &threads("ours")),
    );
    for path in ["/w/one", "/w/two"] {
        script = script
            .case(&list("hidden", path), &either(&none, &none))
            .case(
                &list("git", path),
                &either(&threads("theirs"), &threads("ours")),
            );
    }
    let script = script
        .case(&shows("theirs"), &either(&works("/w/one"), "exit 1"))
        .case(&shows("ours"), &either("exit 1", &works("/w/two")));
    let mut t3 = script.t3();
    t3.data = DataFolders::new(script.home().join(".t3"), Some(&named));
    let checkouts = [repository("/w/acme", &["/w/one", "/w/two"])];
    // The usual one was never used, so it has no server to ask.
    let sessions = read(&t3, &checkouts).unwrap();
    assert_eq!(sessions.open_in(&at("/w/one")), Ok(1));
    assert_eq!(sessions.open_in(&at("/w/two")), Ok(0));
    fs::create_dir_all(script.home().join(".t3/userdata")).unwrap();
    let sessions = read(&t3, &checkouts).unwrap();
    for path in ["/w/one", "/w/two"] {
        assert_eq!(sessions.open_in(&at(path)), Ok(1), "{path}");
    }

    // Each has worktrees of its own.
    let mut script = Script {
        dir: script.dir,
        cases: String::new(),
    };
    let nobodys = "/w/site";
    for path in [nobodys, &usual_own, &named_own] {
        script = script.contains(path, Err(NONE)).stands_for(path, Err(NONE));
    }
    let mut t3 = script.t3();
    t3.data = DataFolders::new(script.home().join(".t3"), Some(&named));
    let checkouts = [repository(nobodys, &[&usual_own, &named_own, "/w/two"])];
    let sessions = read(&t3, &checkouts).unwrap();
    for own in [&usual_own, &named_own] {
        assert_eq!(sessions.open_in(&at(own)), Err(Cause::NoAnswer), "{own}");
    }
    assert_eq!(sessions.open_in(&at("/w/two")), Ok(0));
}

/// One project whose threads all are listed as settled, and `shows` of them.
fn settled_when_listed(thread: Value) -> Script {
    let threads = json!([listed("one", ACME, true)]);
    Script::new()
        .contains("/w/acme", Ok(threads.clone()))
        .contains("/w/one", Err(NONE))
        .stands_for("/w/one", Ok(threads.clone()))
        .contains("/w/two", Err(NONE))
        .stands_for("/w/two", Ok(threads))
        .shows("one", Ok(thread))
        .shows("child", Ok(shown(false, Some("/w/two"), &[])))
}

#[test]
fn a_settled_thread_at_work_again_is_open_with_the_subagents_it_waits_on() {
    let checkouts = [repository("/w/acme", &["/w/one", "/w/two"])];
    let mut running = shown(true, Some("/w/one"), &[]);
    running["status"] = json!("running");
    let waiting = shown(true, Some("/w/one"), &["child"]);
    let unsettled = shown(false, Some("/w/one"), &[]);
    for (thread, in_two) in [(running, 0), (waiting, 1), (unsettled, 0)] {
        let script = settled_when_listed(thread.clone());
        let sessions = read(&script.t3(), &checkouts).unwrap();
        assert_eq!(sessions.open_in(&at("/w/one")), Ok(1), "{thread}");
        assert_eq!(sessions.open_in(&at("/w/two")), Ok(in_two), "{thread}");
    }
}

#[test]
fn a_subagent_without_a_thread_leaves_the_project_in_doubt_and_a_command_does_not() {
    let checkouts = [repository("/w/acme", &["/w/one", "/w/two"])];
    for (kind, in_two) in [
        ("command", Ok(0)),
        ("monitor", Ok(0)),
        ("subagent", Err(Cause::NoAnswer)),
        ("something_new", Err(Cause::NoAnswer)),
    ] {
        let mut thread = shown(false, Some("/w/one"), &[]);
        thread["pendingBackgroundTasks"] = json!([{ "taskId": "task", "kind": kind }]);
        let script = settled_when_listed(thread);
        let sessions = read(&script.t3(), &checkouts).unwrap();
        assert_eq!(sessions.open_in(&at("/w/one")), Ok(1), "{kind}");
        assert_eq!(sessions.open_in(&at("/w/two")), in_two, "{kind}");
        let doubts: Vec<_> = sessions.unanswered().iter().map(|one| &one.id).collect();
        assert_eq!(doubts.is_empty(), in_two.is_ok(), "{kind}");
    }
}

#[test]
fn a_thread_that_moved_between_two_pages_is_found_by_listing_again() {
    let all = [listed("first", ACME, true), listed("moved", ACME, false)];
    let checkouts = [repository("/w/acme", &["/w/one"])];
    let listing = "hidden thread list --project /w/acme --json";
    let with = |script: Script| {
        script
            .contains("/w/one", Err(NONE))
            .stands_for("/w/one", Err(NONE))
            .shows("first", Ok(shown(true, None, &[])))
            .shows("moved", Ok(shown(false, Some("/w/one"), &[])))
    };
    let script = Script::new();
    let counter = script.home().join("listed");
    let does = format!(
        "if [ -e '{0}' ]; then echo '{1}'; else : > '{0}'; echo '{2}'; fi",
        counter.display(),
        json!(all),
        json!(all[..1]),
    );
    let script = with(script.case(listing, &does));
    let sessions = read(&script.t3(), &checkouts).unwrap();
    assert_eq!(sessions.open_in(&at("/w/one")), Ok(1));

    // One that never comes to an end is no answer.
    let script = Script::new();
    let new = listed("NEW", ACME, false).to_string();
    let does = format!(
        "n=; [ -e '{0}' ] && read n < '{0}'; echo \"x$n\" > '{0}'; echo '[{1}]'",
        script.home().join("listed").display(),
        new.replace("NEW", "'\"$n\"'"),
    );
    let script = with(script.case(listing, &does));
    let endless = read(&script.t3(), &checkouts);
    assert_eq!(endless.err(), Some(Cause::NoAnswer));
}

#[test]
fn every_project_a_refusal_names_must_be_made_out() {
    let refusal = |projects: &str| {
        format!(
            "'/w (x)/one' is in a git worktree shared by several projects: {projects}. \
             Pass a project id instead."
        )
    };
    let prefixed = format!("mcp:{}", SITE.to_uppercase());
    let several = refusal(&format!(
        "acme ({ACME}), No (old) project ({SITE}), Kit ({prefixed})"
    ));
    let ids = named(&several).unwrap();
    assert_eq!(ids, [ACME, SITE, &prefixed].map(str::to_owned).into());
    for unknown in ["site-1", ":c8b398ec", &format!("1:{SITE}"), &SITE[1..]] {
        let text = refusal(&format!("acme ({ACME}), Site ({unknown})"));
        assert_eq!(named(&text), None, "{unknown}");
    }
    assert_eq!(named("The server is restarting."), None);
}

#[test]
fn a_project_with_another_kind_of_id_is_not_left_out() {
    let several = |id: &str| {
        format!(
            "'/w/one' is in a folder tracked by several projects: acme ({ACME}), Site ({id}). \
             Pass a project id instead."
        )
    };
    let site = format!("mcp:{SITE}");
    let script = |id: &str| {
        Script::new()
            .contains("/w/acme", Err(&several(id)))
            .contains("/w/one", Err(NONE))
            .stands_for("/w/one", Err(&several(id)))
            .stands_for(ACME, Ok(json!([])))
            .stands_for(&site, Ok(json!([listed("open", &site, false)])))
            .shows("open", Ok(shown(false, Some("/w/one"), &[])))
    };
    let checkouts = [repository("/w/acme", &["/w/one"])];
    let sessions = read(&script(&site).t3(), &checkouts).unwrap();
    assert_eq!(sessions.open_in(&at("/w/one")), Ok(1));
    let unknown = read(&script("site-1").t3(), &checkouts);
    assert_eq!(unknown.err(), Some(Cause::NoAnswer));
}

/// A project whose folder, `/w/acme`, holds two repositories, and one thread of it
/// that works in `folder`.
fn of_two_repositories(folder: &str, settled: bool, worktrees: [&[&str]; 2]) -> Box<dyn Sessions> {
    of_two_repositories_in(Script::new(), folder, settled, worktrees)
}
/// The same for whoever has the script's home.
fn of_two_repositories_in(
    script: Script,
    folder: &str,
    settled: bool,
    worktrees: [&[&str]; 2],
) -> Box<dyn Sessions> {
    let threads = json!([listed("one", ACME, settled)]);
    let mut script = script
        .contains("/w/acme/app", Ok(threads.clone()))
        .contains("/w/acme/kit", Ok(threads.clone()))
        .shows("one", Ok(shown(settled, Some(folder), &[])));
    for worktree in worktrees.concat() {
        script = script
            .contains(worktree, Err(NONE))
            .stands_for(worktree, Ok(threads.clone()));
    }
    let [app, kit] = worktrees;
    let checkouts = [
        repository("/w/acme/app", app),
        repository("/w/acme/kit", kit),
    ];
    read(&script.t3(), &checkouts).unwrap()
}

#[test]
fn a_thread_of_several_repositories_works_in_all_worktrees_of_its_task() {
    let task = "/w/trees/acme/fix-0123456789abcdef";
    let [app, kit] = ["app", "kit"].map(|name| format!("{task}/{name}"));
    let again = format!("{task}-2/app");
    let worktrees: [&[&str]; 2] = [&[&app, &again], &[&kit]];
    // The project's folder holds them, or is one of them.
    for folder in [task, &app] {
        let open = of_two_repositories(folder, false, worktrees);
        for (path, count) in [(&app, 1), (&kit, 1), (&again, 0)] {
            assert_eq!(open.open_in(&at(path)), Ok(count), "{folder} {path}");
        }
        let done = of_two_repositories(folder, true, worktrees);
        for (path, there) in [(&app, true), (&kit, true), (&again, false)] {
            assert_eq!(done.open_in(&at(path)), Ok(0));
            assert_eq!(
                done.last_active(&at(path)).is_some(),
                there,
                "{folder} {path}"
            );
        }
    }
}

#[test]
fn without_the_tasks_folder_the_projects_other_worktrees_cannot_be_told() {
    let worktrees: [&[&str]; 2] = [&["/w/x/app"], &["/w/y/kit"]];
    let open = of_two_repositories("/w/x/app", false, worktrees);
    assert_eq!(open.open_in(&at("/w/x/app")), Ok(1));
    assert_eq!(open.open_in(&at("/w/y/kit")), Err(Cause::NoAnswer));
    let done = of_two_repositories("/w/x/app", true, worktrees);
    // It may have been used in either.
    for path in ["/w/x/app", "/w/y/kit"] {
        assert!(done.last_active(&at(path)).is_some(), "{path}");
    }
}

#[test]
fn a_folder_that_does_not_look_like_a_tasks_is_not_taken_for_one() {
    let script = Script::new();
    let own = Place::of(&script.home().join(".t3/worktrees/fix-0123456789abcdef"));
    let [app, kit] = ["app", "kit"].map(|name| own.path().join(name).display().to_string());
    let open = of_two_repositories_in(script, &app, false, [&[&app], &[&kit]]);
    assert_eq!(open.open_in(&at(&app)), Ok(1));
    assert_eq!(open.open_in(&at(&kit)), Err(Cause::NoAnswer));
}

#[test]
fn a_task_has_a_folder_of_its_own_among_t3_codes_worktrees() {
    let own = at("/h/.t3/worktrees");
    let hash = "0123456789abcdef";
    let t3 = "/h/.t3/worktrees";
    for (folder, task) in [
        (
            format!("{t3}/acme/fix-{hash}/app/deep"),
            Some(format!("{t3}/acme/fix-{hash}")),
        ),
        (format!("{t3}/acme/any/app"), None),
        (format!("{t3}/fix-{hash}/app"), None),
        (format!("{t3}/acme"), None),
        (format!("/w/fix-{hash}/app"), Some(format!("/w/fix-{hash}"))),
        (
            format!("/w/fix-{hash}-12"),
            Some(format!("/w/fix-{hash}-12")),
        ),
        ("/w/fix-0123456789abcdeg/app".into(), None),
        ("/w/fix-12/app".into(), None),
    ] {
        let work = Work::at(at(&folder), &own);
        assert_eq!(work.task, task.map(|task: String| at(&task)), "{folder}");
    }
}

#[test]
fn an_unknown_status_counts_as_running() {
    assert!(at_rest("completed"));
    for status in ["running", "waiting", "something_new"] {
        assert!(!at_rest(status), "{status}");
    }
}

#[test]
fn a_thread_without_the_worktree_field_is_not_one_without_a_worktree() {
    let shown = |worktree: &str| {
        serde_json::from_str::<Shown>(&format!(
            r#"{{"thread":{{"settled":true,"status":"idle"{worktree}}}}}"#
        ))
    };
    assert!(shown(r#","worktreePath":null"#).is_ok());
    assert!(shown("").is_err());
}
