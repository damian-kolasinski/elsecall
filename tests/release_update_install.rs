#![cfg(target_os = "macos")]
//! The real installer, transaction, service restart and rollback; provider/OS adapters are fakes.
use elsecall_contract::build_identity::Digest;
use elsecall_contract::failure::{Failure, Result};
use elsecall_host::paths::Paths;
use elsecall_lifecycle::installation::{self, ServiceManager, Session};
use elsecall_lifecycle::release_update::{
    self, Job, JobId, Phase, Release, ReleaseDownload, ReleaseVersion, StagedRelease, helper,
    selection::{CliSelection, Snapshot},
    store::Store,
};
use elsecall_lifecycle::window_app::{self, WindowLauncher};
use std::{
    fs,
    os::unix::fs::FileExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

struct Manager {
    paths: Paths,
    child: Mutex<Option<Child>>,
    fail_digest: Option<Digest>,
    unavailable_update_digest: Option<Digest>,
    port: u16,
}
impl Manager {
    fn new(paths: Paths, fail_digest: Option<Digest>) -> Self {
        // Reserved for this process: the successor restarts on the same port, and
        // the modes run concurrently with other tests.
        let port = members::free_port();
        Self {
            paths,
            child: Mutex::new(None),
            fail_digest,
            unavailable_update_digest: None,
            port,
        }
    }
}
impl ServiceManager for Manager {
    fn configuration(&self, _: &Paths, _: Session) -> Result<Vec<u8>> {
        Ok(b"test release service".to_vec())
    }
    fn configured_session(&self, _: &[u8]) -> Option<Session> {
        Some(Session::Desktop)
    }
    fn desktop_available(&self) -> Result<bool> {
        Ok(true)
    }
    fn loaded(&self) -> Result<bool> {
        Ok(self
            .child
            .lock()
            .unwrap()
            .as_mut()
            .is_some_and(|child| child.try_wait().unwrap().is_none()))
    }
    fn start(&self, _: &Path, _: Session) -> Result<()> {
        if self
            .unavailable_update_digest
            .is_some_and(|digest| Digest::of_file(&self.paths.executable()).unwrap() == digest)
        {
            fs::write(
                Store::new(&self.paths).directory().join("job.json"),
                b"unreadable",
            )
            .unwrap();
        }
        if self
            .fail_digest
            .is_some_and(|digest| Digest::of_file(&self.paths.executable()).unwrap() == digest)
        {
            return Err(release_update::invalid(
                "The candidate service failed to start.",
            ));
        }
        let child = Command::new(self.paths.executable())
            .arg("serve")
            .env("HOME", &self.paths.home)
            .env("ELSECALL_SERVICE_MANAGER", "process")
            .env("ELSECALL_MACHINE_LOAD", "idle")
            .env("ELSECALL_MACHINE_SPEED", "1")
            .env("ELSECALL_TAILNET_NAME", "mac-mini")
            .env("ELSECALL_TAILNET_ADDRESSES", "127.0.0.1")
            .env("ELSECALL_FLEET_PORT", self.port.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        *self.child.lock().unwrap() = Some(child);
        Ok(())
    }
    fn stop(&self) -> Result<()> {
        if let Some(mut child) = self.child.lock().unwrap().take() {
            unsafe {
                libc::kill(child.id() as i32, libc::SIGTERM);
            }
            let until = std::time::Instant::now() + Duration::from_secs(10);
            while child.try_wait().unwrap().is_none() {
                if std::time::Instant::now() > until {
                    let _ = child.kill();
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        Ok(())
    }
    fn starts_at_boot(&self, _: &Paths) -> bool {
        false
    }
}
impl Drop for Manager {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
struct Download {
    source: PathBuf,
    tamper: bool,
    fail: bool,
}
impl ReleaseDownload for Download {
    fn stage(&self, _: &Release, directory: &Path) -> Result<StagedRelease> {
        if self.fail {
            return Err(Failure::new(
                "signature_rejected",
                "The release signature was rejected.",
                "Retry with a valid signed release.",
            ));
        }
        let executable = directory.join("elsecall");
        fs::copy(&self.source, &executable).unwrap();
        let window = directory.join("elsecall-ui");
        fs::write(&window, b"new-ui").unwrap();
        Ok(StagedRelease {
            digest: if self.tamper {
                Digest::of(b"different")
            } else {
                Digest::of_file(&executable).unwrap()
            },
            window_digest: Digest::of_file(&window).unwrap(),
            executable,
            window,
        })
    }
}
struct Selection {
    fail: bool,
    activated: AtomicUsize,
    restored: AtomicUsize,
}
impl CliSelection for Selection {
    fn snapshot(&self) -> Result<Option<Snapshot>> {
        Ok(Some(Snapshot {
            config: PathBuf::from("/Users/me/.config/mise/config.toml"),
            version: CURRENT.into(),
            identity: None,
            issuer: None,
        }))
    }
    fn activate(&self, _: &Release, _: &StagedRelease, _: &Snapshot) -> Result<()> {
        if self.fail {
            return Err(release_update::invalid("The CLI selection failed."));
        }
        self.activated.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn restore(&self, _: &Release, _: &Snapshot) -> Result<()> {
        self.restored.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn references(&self, _: &Release, _: &Path) -> Result<bool> {
        Ok(false)
    }
}
struct Window {
    fail: bool,
    opened: AtomicUsize,
}
impl WindowLauncher for Window {
    fn sign(&self, _: &Path) -> Result<()> {
        Ok(())
    }
    fn open(&self, _: &Path) -> Result<()> {
        if self.fail {
            return Err(release_update::invalid("The window did not become ready."));
        }
        self.opened.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}
/// This build's version.
const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// The next patch release, which a patched copy of this build claims to be.
fn future() -> String {
    let mut version = semver::Version::parse(CURRENT).unwrap();
    version.patch += 1;
    version.to_string()
}

const PATCH_BLOCK_BYTES: usize = 128 * 1024;

/// Patch just the version strings in the candidate copy. Overlap blocks so
/// that a version split by a read is found, without matching a patch twice.
fn patch_version(file: &fs::File, current: &[u8], next: &[u8]) {
    assert_eq!(current.len(), next.len());
    let version = memchr::memmem::Finder::new(current);
    let mut buffer = vec![0; PATCH_BLOCK_BYTES];
    let len = file.metadata().unwrap().len();
    let mut offset = 0;
    while len - offset >= current.len() as u64 {
        let n = buffer.len().min((len - offset) as usize);
        file.read_exact_at(&mut buffer[..n], offset).unwrap();
        let mut consumed = n - current.len() + 1;
        for index in version.find_iter(&buffer[..n]) {
            file.write_all_at(next, offset + index as u64).unwrap();
            consumed = consumed.max(index + current.len());
        }
        offset += consumed as u64;
    }
}

#[test]
fn a_version_can_cross_a_block_or_end_at_eof() {
    let file = tempfile::tempfile().unwrap();
    let start = (PATCH_BLOCK_BYTES - 2) as u64;
    file.write_all_at(b"1.0.01.0.1_1.0.0", start).unwrap();
    patch_version(&file, b"1.0.0", b"1.0.1");
    let mut patched = [0; 16];
    file.read_exact_at(&mut patched, start).unwrap();
    assert_eq!(&patched, b"1.0.11.0.1_1.0.1");
}

fn variant(directory: &Path) -> PathBuf {
    let binary = directory.join("candidate");
    fs::copy(env!("CARGO_BIN_EXE_elsecall"), &binary).unwrap();
    let file = fs::File::options()
        .read(true)
        .write(true)
        .open(&binary)
        .unwrap();
    patch_version(&file, CURRENT.as_bytes(), future().as_bytes());
    drop(file);
    assert!(
        Command::new("/usr/bin/codesign")
            .args([
                "--force",
                "--sign",
                "-",
                "--identifier",
                "dev.elsecall.test.release"
            ])
            .arg(&binary)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(
        String::from_utf8(
            Command::new(&binary)
                .arg("--version")
                .output()
                .unwrap()
                .stdout
        )
        .unwrap()
        .trim(),
        format!("elsecall {}", future())
    );
    binary
}

/// Where the helper's update fails, if anywhere. Each mode is its own test, so
/// they run concurrently and a failure names the mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Success,
    /// Installing the new executable fails.
    Install,
    /// Activating the new CLI selection fails.
    Selection,
    /// Opening the new window app fails.
    Window,
    /// The download's signature does not verify.
    Signature,
    /// The download was changed after it was signed.
    Tamper,
    /// The successor's update API does not come up.
    UpdateApi,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn helper_survives_the_service_restart_and_updates_every_component() {
    helper_survives_the_service_restart(Mode::Success).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn helper_rolls_back_every_changed_component_when_installing_fails() {
    helper_survives_the_service_restart(Mode::Install).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn helper_rolls_back_every_changed_component_when_selection_fails() {
    helper_survives_the_service_restart(Mode::Selection).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn helper_rolls_back_every_changed_component_when_the_window_fails() {
    helper_survives_the_service_restart(Mode::Window).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn helper_changes_nothing_when_the_signature_fails() {
    helper_survives_the_service_restart(Mode::Signature).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn helper_changes_nothing_when_the_download_was_tampered_with() {
    helper_survives_the_service_restart(Mode::Tamper).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn helper_rolls_back_every_changed_component_when_the_update_api_is_unavailable() {
    helper_survives_the_service_restart(Mode::UpdateApi).await;
}

async fn helper_survives_the_service_restart(mode: Mode) {
    let home = tempfile::Builder::new()
        .prefix("ec-up-install-")
        .tempdir_in("/tmp")
        .unwrap();
    let paths = Paths::for_home(home.path()).unwrap();
    let builds = home.path().join("builds");
    fs::create_dir(&builds).unwrap();
    let original = builds.join("elsecall");
    fs::copy(env!("CARGO_BIN_EXE_elsecall"), &original).unwrap();
    fs::write(builds.join("elsecall-ui"), b"old-ui").unwrap();
    let candidate = variant(home.path());
    let incoming = Digest::of_file(&candidate).unwrap();
    let before = Digest::of_file(&original).unwrap();
    assert_ne!(before, incoming);
    let mut manager = Manager::new(paths.clone(), (mode == Mode::Install).then_some(incoming));
    manager.unavailable_update_digest = (mode == Mode::UpdateApi).then_some(incoming);
    installation::install(&paths, &original, &manager, None).unwrap();
    elsecall_lifecycle::installation::ready::confirm(&paths, &before.build_id(), true)
        .await
        .unwrap();
    let old_window = Window {
        fail: false,
        opened: AtomicUsize::new(0),
    };
    window_app::publish(&paths, &old_window).unwrap();
    let store = Store::new(&paths);
    store.prepare(&paths).unwrap();
    let job = Job {
        id: JobId::new().unwrap(),
        release: Release {
            version: ReleaseVersion::try_from(future()).unwrap(),
        },
        from_build: before.build_id(),
        started_at_ms: release_update::now_millis(),
        reopen: true,
        wait_seconds: 1,
        phase: Phase::Starting,
        updated_at: release_update::now(),
    };
    store.save_job(&job).unwrap();
    let selection = Selection {
        fail: mode == Mode::Selection,
        activated: AtomicUsize::new(0),
        restored: AtomicUsize::new(0),
    };
    let window = Window {
        fail: mode == Mode::Window,
        opened: AtomicUsize::new(0),
    };
    fs::write(store.worker(&job.id), b"worker executable").unwrap();
    // A monitor/status probe may own the lock when the helper starts.
    let probe = store.helper_lock().unwrap().unwrap();
    let release_probe = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(60)).await;
        drop(probe);
    });
    helper::run(
        &paths,
        &job.id,
        &Download {
            source: candidate,
            tamper: mode == Mode::Tamper,
            fail: mode == Mode::Signature,
        },
        &selection,
        &manager,
        &window,
    )
    .await
    .unwrap();
    release_probe.await.unwrap();
    assert!(!store.worker(&job.id).exists());
    assert!(
        !paths
            .home
            .join(".local/share/elsecall/releases")
            .join(job.id.as_str())
            .exists(),
        "unused cache is removed"
    );
    let completed = store.job().unwrap().unwrap();
    if mode == Mode::Success {
        assert!(
            matches!(completed.phase, Phase::Succeeded),
            "{}",
            serde_json::to_string(&completed).unwrap()
        );
        assert_eq!(Digest::of_file(&paths.executable()).unwrap(), incoming);
        assert_eq!(fs::read(paths.window_executable()).unwrap(), b"new-ui");
        assert_eq!(window.opened.load(Ordering::SeqCst), 1);
    } else {
        assert!(
            matches!(completed.phase,Phase::Failed{rolled_back,..} if rolled_back==!matches!(mode,Mode::Signature|Mode::Tamper)),
            "{mode:?}: {}",
            serde_json::to_string(&completed).unwrap()
        );
        assert_eq!(
            Digest::of_file(&paths.executable()).unwrap(),
            before,
            "{mode:?}"
        );
        assert_eq!(
            fs::read(paths.window_executable()).unwrap(),
            b"old-ui",
            "{mode:?}"
        );
        assert_eq!(
            fs::read(paths.window_app().join("Contents/MacOS/Elsecall")).unwrap(),
            b"old-ui",
            "{mode:?}"
        );
        assert_eq!(
            selection.restored.load(Ordering::SeqCst),
            usize::from(mode == Mode::Window)
        );
    }
    // The successor exposes the same durable job and releases its admission hold.
    let status: release_update::Status = elsecall_host::client::get(&paths.socket(), "/v1/update")
        .await
        .unwrap();
    assert_eq!(status.job.unwrap().id, job.id);
    manager.stop().unwrap();
}

use crate::members;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn detached_production_helper_installs_a_verified_future_build_and_outlives_its_parent_service()
 {
    use std::os::unix::fs::PermissionsExt;
    let builds = tempfile::Builder::new()
        .prefix("ec-release-e2e-")
        .tempdir_in("/tmp")
        .unwrap();
    let candidate = variant(builds.path());
    let mise = builds.path().join("mise");
    let script = builds.path().join("mise.py");
    fs::write(
        &script,
        r#"
import os,sys,json,shutil
from pathlib import Path
args=sys.argv[1:]
if args[0]=='ls': print('[]')
elif args[0]=='trust': pass
elif args[0]=='install':
    root=Path(os.environ['MISE_DATA_DIR'])/'installs/release';root.mkdir(parents=True)
    shutil.copy2(os.environ['TEST_RELEASE_CLI'],root/'elsecall')
    (root/'elsecall-ui').write_bytes(b'future-window')
    (root/'.mise-packslip.json').write_text('{}')
elif args[0]=='which': print(Path(os.environ['MISE_DATA_DIR'])/'installs/release/elsecall')
else: sys.exit(1)
"#,
    )
    .unwrap();
    fs::write(
        &mise,
        format!(
            "#!/bin/sh\nexec /usr/bin/python3 '{}' \"$@\"\n",
            script.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&mise, fs::Permissions::from_mode(0o700)).unwrap();
    let mut member = members::TestMember::install_with(
        "mac-mini",
        Path::new(env!("CARGO_BIN_EXE_elsecall")),
        "",
        &[
            ("ELSECALL_MISE", mise.to_str().unwrap()),
            ("TEST_RELEASE_CLI", candidate.to_str().unwrap()),
        ],
    );
    let paths = Paths::for_home(member.home.path()).unwrap();
    let old_pid = member.installed_pid();
    let store = Store::new(&paths);
    store
        .save_discovery(&release_update::Discovery {
            latest: Some(Release {
                version: ReleaseVersion::try_from(future()).unwrap(),
            }),
            checked_at: Some(release_update::now()),
            error: None,
        })
        .unwrap();
    member.restart();
    let job: Job = elsecall_host::client::post_within(
        &paths.socket(),
        "/v1/update/install",
        serde_json::json!({"reopen":false,"wait_seconds":2}),
        Duration::from_secs(30),
    )
    .await
    .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(90);
    loop {
        if let Ok(status) =
            elsecall_host::client::get::<release_update::Status>(&paths.socket(), "/v1/update")
                .await
            && let Some(current) = status.job
            && current.id == job.id
            && current.phase.terminal()
        {
            assert!(
                matches!(current.phase, Phase::Succeeded),
                "{}",
                serde_json::to_string(&current).unwrap()
            );
            assert_eq!(status.current_version.to_string(), future());
            assert!(status.available.is_none());
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "detached update did not finish"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_ne!(member.installed_pid(), old_pid);
    assert_eq!(
        Digest::of_file(&paths.executable()).unwrap(),
        Digest::of_file(&candidate).unwrap()
    );
    // Terminal state can be observed just before the helper drops its guard.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while store.worker(&job.id).exists() {
        assert!(std::time::Instant::now() < deadline, "worker copy leaked");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
