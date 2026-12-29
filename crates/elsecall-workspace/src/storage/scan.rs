//! Measure a fixed set of development directories. Never accept paths from callers.
//! Stay on the workspace volume and skip symlinks, including intermediate components.
use super::history::{Size, Sizes};
use crate::tree_walk::{DIRECTORY, Next, Walked, walk};
use elsecall_contract::storage::Category;
use elsecall_host::cancellation::Cancellation;
use rustix::fs::{FileType, Mode, open, openat};
use std::{fs, io, ops::ControlFlow, os::unix::fs::MetadataExt, path::Path};

pub(super) fn measure(
    home: &Path,
    workspace: &Path,
    stop: &Cancellation,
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

fn add(size: &mut Size, base: &Path, relative: &str, device: u64, stop: &Cancellation) {
    let Ok(mut root) = open(base, DIRECTORY, Mode::empty()) else {
        size.partial = true;
        return;
    };
    for component in relative.split('/') {
        match openat(&root, component, DIRECTORY, Mode::empty()) {
            Ok(fd) => root = fd,
            Err(rustix::io::Errno::NOENT) => return,
            Err(_) => {
                size.partial = true;
                return;
            }
        }
    }
    let walked = walk(root, device, &mut |entry| {
        if stop.is_over() {
            return ControlFlow::Break(());
        }
        if entry.kind() == FileType::Symlink {
            return ControlFlow::Continue(Next::Skip);
        }
        let Ok(meta) = entry.stat() else {
            return ControlFlow::Continue(Next::Unread);
        };
        if meta.st_dev as u64 != device {
            return ControlFlow::Continue(Next::Skip);
        }
        size.bytes = size
            .bytes
            .saturating_add((meta.st_blocks as u64).saturating_mul(512));
        ControlFlow::Continue(Next::Descend)
    });
    size.partial |= matches!(walked, Walked::Partly(_));
}
