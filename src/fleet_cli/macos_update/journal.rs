//! A single durable outstanding restart. Disconnects, including the master's
//! own reboot, must never be treated as permission to submit another install.
use super::target::Target;
use elsecall_contract::failure::{Failure, Result};
use elsecall_host::{paths::Paths, private_files};
use elsecall_peers::{member_key::PublicKey, roster::MemberName};
use serde::{Deserialize, Serialize};
use std::{fs, io::ErrorKind, path::PathBuf};

#[derive(Serialize, Deserialize)]
pub(super) struct Pending {
    pub member: MemberName,
    pub key: PublicKey,
    pub target: Target,
    pub epoch: u64,
}
pub(super) struct Journal(PathBuf);

impl Journal {
    pub(super) fn new(paths: &Paths) -> Result<Self> {
        private_files::check_directory(&paths.data)?;
        Ok(Self(paths.data.join("macos-update-pending.json")))
    }
    pub(super) fn lock(&self) -> Result<fs::File> {
        private_files::try_lock(&self.0.with_extension("lock"))?.ok_or_else(|| {
            Failure::new(
                "macos_rollout_busy",
                "Another rollout command holds the lock.",
                "Use fleet macos-update status to follow it.",
            )
        })
    }
    pub(super) fn pending(&self) -> Result<Option<Pending>> {
        match fs::read(&self.0) {
            Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|_| {
                Failure::new(
                    "invalid_rollout_state",
                    "Cannot read the outstanding macOS update.",
                    "Inspect the rollout state before issuing another restart.",
                )
            }),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(Failure::io("Read pending macOS update", e)),
        }
    }
    pub(super) fn record(&self, pending: &Pending) -> Result<()> {
        private_files::write(
            &self.0,
            &serde_json::to_vec(pending).expect("pending update serializes"),
            0o600,
        )?;
        self.sync_directory()
    }
    pub(super) fn clear(&self) -> Result<()> {
        fs::remove_file(&self.0).map_err(|e| Failure::io("Clear verified macOS update", e))?;
        self.sync_directory()
    }
    fn sync_directory(&self) -> Result<()> {
        fs::File::open(self.0.parent().expect("journal in state directory"))
            .and_then(|dir| dir.sync_all())
            .map_err(|e| Failure::io("Sync macOS update journal directory", e))
    }
}
