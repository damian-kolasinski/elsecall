//! The saved scorecard later ones compare with: one owner-only JSON file,
//! replaced whole so a crash never leaves half a baseline.
use crate::scorecard::Scorecard;
use elsecall_contract::failure::{Failure, Result};
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;

pub const FILE_NAME: &str = "scorecard-baseline.json";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Baseline {
    pub saved_at: Timestamp,
    pub scorecard: Scorecard,
}

/// The baseline at `path`, or `None` when there is none yet.
pub fn read(path: &Path) -> Result<Option<Baseline>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Failure::io("Read the scorecard baseline", e)),
    };
    serde_json::from_slice(&bytes).map(Some).map_err(|_| {
        Failure::new(
            "invalid_baseline",
            "The scorecard baseline is not a scorecard this build can read.",
            "Save a new one with elsecall scorecard --save-baseline, or pass --no-compare.",
        )
    })
}

/// Saves `scorecard` as the baseline at `path`, replacing any earlier one.
pub fn write(path: &Path, scorecard: &Scorecard, now: Timestamp) -> Result<Baseline> {
    let baseline = Baseline {
        saved_at: now,
        scorecard: scorecard.clone(),
    };
    let bytes = serde_json::to_vec_pretty(&baseline).expect("a scorecard serializes");
    if let Some(parent) = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty() && !p.exists())
    {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
            .map_err(|e| Failure::io("Create the scorecard baseline's directory", e))?;
    }
    let temporary = path.with_extension("json.partial");
    let _ = std::fs::remove_file(&temporary);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&temporary)
        .map_err(|e| Failure::io("Create the scorecard baseline", e))?;
    let written = file
        .write_all(&bytes)
        .and_then(|_| file.sync_all())
        .and_then(|_| std::fs::rename(&temporary, path));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&temporary);
        return Err(Failure::io("Write the scorecard baseline", e));
    }
    Ok(baseline)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scorecard::span::{Rule, Span};
    use std::collections::BTreeMap;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_saved_baseline_reads_back_owner_only_and_a_missing_one_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing").join(FILE_NAME);
        assert_eq!(read(&path).unwrap(), None);
        let card = Scorecard {
            window: Span::new(
                Timestamp::from_millis(0),
                Timestamp::from_millis(1),
                Rule::TraceSpan,
            ),
            members: vec!["mac-mini".into()],
            fleet: BTreeMap::new(),
            per_member: BTreeMap::new(),
        };
        let saved = write(&path, &card, Timestamp::from_millis(5)).unwrap();
        write(&path, &card, Timestamp::from_millis(6)).unwrap();
        let read_back = read(&path).unwrap().unwrap();
        assert_eq!(read_back.scorecard, saved.scorecard);
        assert_eq!(read_back.saved_at, Timestamp::from_millis(6));
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        std::fs::write(&path, b"{}").unwrap();
        assert_eq!(read(&path).unwrap_err().code, "invalid_baseline");
    }
}
