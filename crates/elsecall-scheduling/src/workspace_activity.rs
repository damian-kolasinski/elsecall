//! When each working tree was last used by runs, from the request records.
use crate::{
    record::WorkspaceIdentity,
    records::{Records, failure},
};
use elsecall_contract::failure::Result;
use elsecall_contract::scheduling_model::{request::WorkspaceRef, timestamp::Timestamp};
use rusqlite::params;

/// What runs in one working tree did. The records name it only by an opaque
/// identity, so it can be recognised but not read back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceActivity {
    calling_member: String,
    workspace: String,
    /// A run or lease that has not ended uses it.
    pub active: bool,
    pub last_at: Timestamp,
}
impl WorkspaceActivity {
    /// Whether this is about the working tree at `root` on its calling member.
    pub fn is_of(&self, root: &str) -> bool {
        let reference = WorkspaceRef {
            root: root.to_owned(),
            common_dir: String::new(),
        };
        WorkspaceIdentity::of(&self.calling_member, &reference).workspace == self.workspace
    }
}

impl Records {
    /// The working trees used since `since`, or still in use, however long ago the
    /// request was made.
    /// Leases that were granted before their working tree was recorded are left out.
    pub fn workspace_activity(&self, since: Timestamp) -> Result<Vec<WorkspaceActivity>> {
        let connection = self.reader()?;
        let mut statement = connection
            .prepare(
                "SELECT json_extract(record, '$.calling_member'),
                        json_extract(record, '$.workspace.workspace') AS workspace,
                        MAX(state != 'ended') AS active,
                        MAX(requested_at + COALESCE(json_extract(record, '$.waited_ms'), 0)
                            + COALESCE(run_ms, 0)) AS last_at
                 FROM requests
                 WHERE workspace IS NOT NULL
                 GROUP BY 1, 2
                 HAVING active OR last_at >= ?1",
            )
            .map_err(failure)?;
        statement
            .query_map(params![since.millis() as i64], |row| {
                Ok(WorkspaceActivity {
                    calling_member: row.get(0)?,
                    workspace: row.get(1)?,
                    active: row.get(2)?,
                    last_at: Timestamp::from_millis(
                        u64::try_from(row.get::<_, i64>(3)?).unwrap_or(0),
                    ),
                })
            })
            .map_err(failure)?
            .collect::<rusqlite::Result<_>>()
            .map_err(failure)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_up_each_working_tree_and_recognises_it_by_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("records.sqlite");
        let records = Records::open(&path).unwrap();
        let identity = |root: &str| {
            WorkspaceIdentity::of(
                "mac-mini",
                &WorkspaceRef {
                    root: root.into(),
                    common_dir: "/w/acme/.git".into(),
                },
            )
        };
        let insert = |id: &str, state: &str, at: i64, run_ms: Option<i64>, root: Option<&str>| {
            let record = serde_json::json!({
                "calling_member": "mac-mini",
                "workspace": root.map(identity),
                "waited_ms": 5,
            });
            rusqlite::Connection::open(&path)
                .unwrap()
                .execute(
                    "INSERT INTO requests (run_id, state, requested_at, run_ms, completed, record)
                     VALUES (?1, ?2, ?3, ?4, 1, ?5)",
                    params![id, state, at, run_ms, record.to_string()],
                )
                .unwrap();
        };
        insert("r-1", "ended", 1_000, Some(200), Some("/w/one"));
        insert("r-2", "ended", 2_000, Some(300), Some("/w/one"));
        insert("r-3", "running", 10, None, Some("/w/two"));
        insert("r-4", "ended", 10, Some(1), Some("/w/old"));
        insert("r-5", "ended", 3_000, Some(1), None);
        insert("r-6", "ended", 10, Some(600), Some("/w/long"));
        let activity = records
            .workspace_activity(Timestamp::from_millis(500))
            .unwrap();
        assert_eq!(activity.len(), 3);
        let of = |root: &str| activity.iter().find(|a| a.is_of(root));
        let one = of("/w/one").unwrap();
        assert_eq!((one.active, one.last_at.millis()), (false, 2_305));
        assert!(of("/w/two").unwrap().active, "however long ago it started");
        assert_eq!(of("/w/long").unwrap().last_at.millis(), 615);
        assert!(of("/w/old").is_none());
    }
}
