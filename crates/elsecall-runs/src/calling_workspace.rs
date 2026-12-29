//! The working tree a request for work on this machine was made in. It places
//! nothing; the request records keep its opaque identity.
use elsecall_contract::scheduling_model::request::WorkspaceRef;
use elsecall_workspace::snapshot;
use std::{path::Path, time::Duration};

/// Asking git takes milliseconds, unless the disk or a program it is configured to
/// run hangs.
const LIMIT: Duration = Duration::from_secs(2);

/// `None` outside a working tree, and when it cannot be told in time: failing to look
/// must not stop local work.
pub(crate) fn identify(directory: &Path) -> Option<WorkspaceRef> {
    snapshot::locate_within(directory, LIMIT)
        .ok()
        .flatten()
        .map(|workspace| WorkspaceRef {
            root: workspace.root_text,
            common_dir: workspace.common_dir,
        })
        .filter(|workspace| workspace.validate().is_ok())
}
