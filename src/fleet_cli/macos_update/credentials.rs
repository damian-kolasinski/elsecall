//! Resolve one volume-owner credential on the master, just before it is needed.
use super::fleet::Member;
use elsecall_contract::failure::{Failure, Result};
use std::{path::Path, process::Stdio};
use tokio::{io::AsyncReadExt, process::Command};

pub(super) async fn password(
    helper: Option<&Path>,
    member: &Member,
) -> Result<zeroize::Zeroizing<String>> {
    use std::io::IsTerminal;
    let Some(helper) = helper else {
        let input = std::io::stdin();
        return crate::piped_password::read(&mut input.lock(), input.is_terminal());
    };
    let failed = || {
        Failure::new(
            "macos_credential_unavailable",
            format!(
                "The password helper did not return a credential for {}.",
                member.name
            ),
            "Check the helper and its access to the member's owner credential.",
        )
    };
    let mut child = Command::new(helper)
        .arg(member.name.as_str())
        .arg(member.key.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| failed())?;
    let mut bytes = zeroize::Zeroizing::new(Vec::new());
    child
        .stdout
        .take()
        .expect("piped")
        .take(4097)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| failed())?;
    if bytes.len() > 4096 || !child.wait().await.map_err(|_| failed())?.success() {
        return Err(failed());
    }
    crate::piped_password::read(&mut bytes.as_slice(), false)
}
