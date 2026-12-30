//! A private folder for what git writes while it is asked a question: the objects of a
//! trial merge, an index. It is removed with them.
use std::{
    fs::File,
    io,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const SCRATCH: &str = "elsecall-trial-merge-";

pub(crate) struct Scratch(PathBuf);
impl Scratch {
    pub(crate) fn new() -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "{SCRATCH}{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
    /// A file in it with this content, to be read by a program.
    pub(crate) fn input(&self, name: &str, content: &[u8]) -> io::Result<File> {
        let path = self.0.join(name);
        std::fs::write(&path, content)?;
        File::open(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Removes what a service that was killed during a scan left in `folder`.
pub(crate) fn clear_abandoned(folder: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let owner = name
            .to_str()
            .and_then(|name| name.strip_prefix(SCRATCH)?.split('-').next())
            .and_then(|pid| pid.parse::<libc::pid_t>().ok())
            .filter(|pid| *pid > 0);
        let Some(pid) = owner else { continue };
        // SAFETY: signal 0 only asks whether the process is there.
        let gone = unsafe { libc::kill(pid, 0) } != 0
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
        if gone {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_folders_of_processes_that_are_gone_are_cleared() {
        let folder = tempfile::tempdir().unwrap();
        let mut ended = std::process::Command::new("/usr/bin/true");
        let mut ended = elsecall_host::child_start::spawn(&mut ended).unwrap();
        ended.wait().unwrap();
        let named = |rest: String| folder.path().join(format!("{SCRATCH}{rest}"));
        let (gone, own) = (
            named(format!("{}-0", ended.id())),
            named(format!("{}-0", std::process::id())),
        );
        let other = folder.path().join("somebody-else");
        for path in [&gone, &own, &other] {
            std::fs::create_dir_all(path.join("info")).unwrap();
        }
        clear_abandoned(folder.path());
        assert!(!gone.exists() && own.exists() && other.exists());
    }
}
