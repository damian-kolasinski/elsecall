//! Records the commit a local build was made on top of, so the fleet can tell local
//! builds apart. Release packaging sets `ELSECALL_RELEASE_BUILD=1`, and a release
//! names its version instead. Only this package reads the commit, so a new commit
//! rebuilds the binary's own package and nothing below it. Uncommitted changes are
//! not marked: the script reruns when HEAD moves, not on every edit.
use std::{
    path::{Path, PathBuf},
    process::Command,
};

const RELEASE: &str = "ELSECALL_RELEASE_BUILD";

fn git(arguments: &[&str]) -> Option<String> {
    let output = Command::new("git").args(arguments).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// Reruns this script when HEAD moves. Git appends to the worktree's own HEAD
/// reflog on every move (commit, amend, reset, rebase, checkout, pull), whether the
/// branch ref is loose or packed, and `--git-path` finds it in a worktree too.
/// HEAD itself covers repositories that keep no reflog, and the reftable
/// directory those that store refs in one.
fn watch_head() {
    for path in ["logs/HEAD", "HEAD", "reftable"] {
        if let Some(resolved) = git(&["rev-parse", "--git-path", path])
            && Path::new(&resolved).exists()
        {
            println!("cargo:rerun-if-changed={resolved}");
        }
    }
}

/// Whether this package is the top of its own checkout, rather than a source tree
/// without history inside another repository.
fn own_checkout() -> bool {
    let Some(top) = git(&["rev-parse", "--show-toplevel"]) else {
        return false;
    };
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    match (Path::new(&top).canonicalize(), manifest.canonicalize()) {
        (Ok(top), Ok(manifest)) => top == manifest,
        _ => false,
    }
}

fn main() {
    println!("cargo:rerun-if-env-changed={RELEASE}");
    if std::env::var(RELEASE).as_deref() == Ok("1") || !own_checkout() {
        return;
    }
    watch_head();
    if let Some(commit) = git(&["rev-parse", "--short=8", "HEAD"]) {
        println!("cargo:rustc-env=ELSECALL_COMMIT={commit}");
    }
}
