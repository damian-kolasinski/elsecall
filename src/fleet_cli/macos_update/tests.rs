//! Exercise the real ordering, credential requests and durable journal with
//! a fleet boundary whose Macs can reboot, disappear, or refuse a password.
use super::*;
use elsecall_contract::scheduling_model::capacity::Cores;
use elsecall_peers::member_key::MemberKey;
use std::cell::{Cell, RefCell};

const LABEL: &str = "macOS 27.2.1-26B131";
struct FleetBoundary {
    view: RefCell<Value>,
    credentials: RefCell<Vec<String>>,
    installs: RefCell<Vec<String>>,
    finish: Cell<bool>,
    refuse: Cell<bool>,
}
impl FleetBoundary {
    fn new() -> Self {
        let members: Vec<_> = ["macbook-pro", "mac-mini"].into_iter().map(|name| json!({
            "name":name, "key":MemberKey::generate().unwrap().public(), "this_member":name=="mac-mini",
            "readiness":"ready","reachability":"reachable","in_sync":true,"version_skew":false,
            "status":{"machine":{"os":"macos","os_version":"26.4","os_build":"25E246"},"active_grants":{"total":0}}
        })).collect();
        Self {
            view: RefCell::new(
                json!({"epoch":1,"master":"mac-mini","enrolled":true,"members":members}),
            ),
            credentials: Default::default(),
            installs: Default::default(),
            finish: Cell::new(true),
            refuse: Cell::new(false),
        }
    }
    fn boot(&self, name: &MemberName) {
        let mut view = self.view.borrow_mut();
        let member = view["members"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|m| m["name"] == name.as_str())
            .unwrap();
        member["status"]["machine"] =
            json!({"os":"macos","os_version":"27.2.1","os_build":"26B131"});
    }
}
impl Macs for FleetBoundary {
    async fn snapshot(&self) -> Result<Snapshot> {
        Ok(serde_json::from_value(self.view.borrow().clone()).unwrap())
    }
    async fn catalog(&self, _: &Member) -> Result<Catalog> {
        Ok(Catalog {
            capacity: Cores::ONE,
            ac_power: true,
            offers: vec![LABEL.parse().unwrap()],
        })
    }
    async fn password(&self, member: &Member) -> Result<zeroize::Zeroizing<String>> {
        let name = &member.name;
        self.credentials.borrow_mut().push(name.to_string());
        Ok(zeroize::Zeroizing::new(format!("fixture-{name}")))
    }
    async fn install(
        &self,
        m: &Member,
        _: &Snapshot,
        _: &Target,
        _: &Catalog,
        password: &str,
    ) -> Result<Submission> {
        assert_eq!(password, format!("fixture-{}", m.name));
        self.installs.borrow_mut().push(m.name.to_string());
        if self.refuse.get() {
            return Ok(Submission::Refused(Failure::new(
                "macos_install_refused",
                "Owner authorization refused.",
                "Retry.",
            )));
        }
        if self.finish.get() {
            self.boot(&m.name);
        }
        Ok(Submission::AwaitVerification)
    }
}
fn journal() -> (tempfile::TempDir, Journal) {
    let dir = tempfile::Builder::new()
        .prefix("ec-os")
        .tempdir_in("/tmp")
        .unwrap();
    let paths = Paths::for_home(dir.path()).unwrap();
    elsecall_host::private_files::directory(&paths.data).unwrap();
    (dir, Journal::new(&paths).unwrap())
}
#[tokio::test]
async fn verifies_every_boot_before_advancing_and_skips_verified_members() {
    let (_dir, journal) = journal();
    let fleet = FleetBoundary::new();
    let target = LABEL.parse().unwrap();
    assert_eq!(
        apply(&fleet, &journal, &target, None, Duration::ZERO)
            .await
            .unwrap()["state"],
        "complete"
    );
    assert_eq!(&*fleet.installs.borrow(), &["macbook-pro", "mac-mini"]);
    assert!(journal.pending().unwrap().is_none());
    apply(&fleet, &journal, &target, None, Duration::ZERO)
        .await
        .unwrap();
    assert_eq!(&*fleet.credentials.borrow(), &["macbook-pro", "mac-mini"]);
}
#[tokio::test]
async fn an_unverified_restart_survives_a_new_client_without_resubmission() {
    let (dir, journal) = journal();
    let fleet = FleetBoundary::new();
    fleet.finish.set(false);
    let target = LABEL.parse().unwrap();
    let laptop = "macbook-pro".parse().unwrap();
    for _ in 0..2 {
        let journal = Journal::new(&Paths::for_home(dir.path()).unwrap()).unwrap();
        let error = apply(&fleet, &journal, &target, Some(&laptop), Duration::ZERO)
            .await
            .unwrap_err();
        assert_eq!(error.code, "macos_restart_unverified");
    }
    assert_eq!(journal.pending().unwrap().unwrap().member, laptop);
    assert_eq!(&*fleet.installs.borrow(), &["macbook-pro"]);
    fleet.boot(&laptop);
    let result = apply(&fleet, &journal, &target, Some(&laptop), Duration::ZERO)
        .await
        .unwrap();
    assert_eq!(result["state"], "verified");
    assert!(journal.pending().unwrap().is_none());
}
#[tokio::test]
async fn refuses_out_of_order_busy_or_rejected_requests() {
    let (_dir, journal) = journal();
    let fleet = FleetBoundary::new();
    let target = LABEL.parse().unwrap();
    let mini = "mac-mini".parse().unwrap();
    let err = apply(&fleet, &journal, &target, Some(&mini), Duration::ZERO)
        .await
        .unwrap_err();
    assert_eq!(err.code, "macos_update_order");
    fleet.view.borrow_mut()["members"][0]["status"]["active_grants"]["total"] = json!(1);
    assert_eq!(
        apply(&fleet, &journal, &target, None, Duration::ZERO)
            .await
            .unwrap_err()
            .code,
        "macos_member_busy"
    );
    assert!(fleet.credentials.borrow().is_empty());
    fleet.view.borrow_mut()["members"][0]["status"]["active_grants"]["total"] = json!(0);
    fleet.refuse.set(true);
    assert_eq!(
        apply(&fleet, &journal, &target, None, Duration::ZERO)
            .await
            .unwrap_err()
            .code,
        "macos_install_refused"
    );
    assert!(journal.pending().unwrap().is_none());
}
