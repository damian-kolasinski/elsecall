//! Measure a fixed set of development directories. Never accept paths from callers.
//! Stay on the workspace volume and skip symlinks, including intermediate components.
use super::history::{Size, Sizes};
use elsecall_contract::storage::Category;
use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, fstat, open, openat, statat};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{fs, io, os::unix::fs::MetadataExt, path::Path};

pub(super) fn measure(
    home: &Path,
    workspace: &Path,
    stop: &AtomicBool,
) -> io::Result<(Sizes, u64)> {
    let device = workspace
        .ancestors()
        .find_map(|p| fs::metadata(p).ok())
        .ok_or(io::ErrorKind::NotFound)?
        .dev();
    let mut sizes = Sizes::new();
    use Category::*;
    for (category, relative) in [
        (Worktrees, ".t3/worktrees"),
        (Worktrees, ".codex/worktrees"),
        (ToolCaches, ".cache"),
        (AppCaches, "Library/Caches"),
        (Simulators, "Library/Developer/CoreSimulator"),
        (Xcode, "Library/Developer/Xcode"),
        (Developer, "Developer"),
    ] {
        add(
            sizes.entry(category).or_default(),
            home,
            relative,
            device,
            stop,
        );
    }
    // A service running with an isolated home must not inventory the host's apps.
    if home.parent() == Some(Path::new("/Users")) {
        add(
            sizes.entry(Applications).or_default(),
            Path::new("/"),
            "Applications",
            device,
            stop,
        );
        add(
            sizes.entry(Simulators).or_default(),
            Path::new("/"),
            "Library/Developer/CoreSimulator",
            device,
            stop,
        );
    }
    Ok((sizes, device))
}

fn add(size: &mut Size, base: &Path, relative: &str, device: u64, stop: &AtomicBool) {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let Ok(mut root) = open(base, flags, Mode::empty()) else {
        size.partial = true;
        return;
    };
    for component in relative.split('/') {
        match openat(&root, component, flags, Mode::empty()) {
            Ok(fd) => root = fd,
            Err(rustix::io::Errno::NOENT) => return,
            Err(_) => {
                size.partial = true;
                return;
            }
        }
    }
    // Hold only the ancestors of the directory being read. Resolve each child
    // relative to its open parent even if a worktree is renamed during the scan.
    let mut stack = Vec::new();
    let descend = |fd: rustix::fd::OwnedFd| -> rustix::io::Result<Option<Dir>> {
        if fstat(&fd)?.st_dev as u64 != device {
            return Ok(None);
        }
        Dir::new(fd).map(Some)
    };
    match descend(root) {
        Ok(Some(dir)) => stack.push(dir),
        Ok(None) => return,
        Err(_) => {
            size.partial = true;
            return;
        }
    }
    while let Some(dir) = stack.last_mut() {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let Some(entry) = dir.read() else {
            stack.pop();
            continue;
        };
        let Ok(entry) = entry else {
            size.partial = true;
            stack.pop();
            continue;
        };
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        let Ok(parent) = dir.fd() else {
            size.partial = true;
            continue;
        };
        let Ok(meta) = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) else {
            size.partial = true;
            continue;
        };
        if meta.st_dev as u64 != device {
            continue;
        }
        let kind = FileType::from_raw_mode(meta.st_mode);
        if kind == FileType::Symlink {
            continue;
        }
        size.bytes = size
            .bytes
            .saturating_add((meta.st_blocks as u64).saturating_mul(512));
        if kind == FileType::Directory {
            match openat(parent, name, flags, Mode::empty()).and_then(descend) {
                Ok(Some(child)) => stack.push(child),
                Ok(None) => {}
                Err(_) => size.partial = true,
            }
        }
    }
}
