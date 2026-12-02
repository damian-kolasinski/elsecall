//! Declared outputs: produced paths a placed run brings back to the caller.
//!
//! The member surveys each declared path before the command starts and when it
//! exits ([`output_survey`](super::output_survey)), path by path: what the run
//! created, changed and removed under each output. The files it created or
//! changed are snapshotted at the exit and described, with digests, from the
//! snapshot ([`output_snapshot`](super::output_snapshot)). The caller treats the
//! description as untrusted ([`validate`]) and applies only those changes: it
//! writes each such file, removes what the run removed unless it changed on the
//! caller while the run ran, and leaves every other path of the output as it is,
//! so other work writing there is never disturbed
//! ([`output_return`](super::output_return)). Whatever does not come back is named
//! with its cause ([`not_returned`](super::not_returned)). Links are neither
//! followed nor returned, on either side.
use crate::{digest::Digest, path::WorkspacePath};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Most outputs one run may declare.
pub const MAXIMUM_DECLARED: usize = 64;
/// Most entries one run's outputs may hold, and most bytes.
pub const MAXIMUM_ENTRIES: usize = 200_000;
pub const MAXIMUM_BYTES: u64 = 16 << 30;
/// The largest encoded description or request the other side accepts.
pub const MAXIMUM_LISTING: usize = 64 << 20;

/// One regular file of a returned output.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputFile {
    pub path: WorkspacePath,
    pub mode: u32,
    pub size: u64,
    pub digest: Digest,
}

/// What a run changed at or under one declared output; only that comes back, and
/// every other path the caller has there stays as it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changed {
    pub output: WorkspacePath,
    /// Paths the member had before the command and no longer had, or had as
    /// another kind, when it exited.
    pub removed: Vec<WorkspacePath>,
    /// Directories the run created.
    pub directories: Vec<WorkspacePath>,
    /// Regular files the run created or changed.
    pub files: Vec<OutputFile>,
    /// Links and other entries the run created, which are not returned.
    pub skipped: Vec<WorkspacePath>,
}

/// Text from the other member, made safe to show: control characters escaped and
/// at most `limit` characters.
pub fn sanitized(text: &str, limit: usize) -> String {
    let mut out: String = text
        .chars()
        .take(limit)
        .flat_map(char::escape_debug)
        .collect();
    if text.chars().count() > limit {
        out.push('…');
    }
    out
}

/// Checks changes a member reported against the outputs the caller declared: each
/// a declared output, each path at or under it and listed once, nothing inside a
/// file or a skipped entry, and within the size bounds.
pub fn validate(changes: &[Changed], declared: &[WorkspacePath]) -> Result<(), String> {
    let mut total = 0u64;
    let mut entries = 0usize;
    let mut outputs = HashSet::new();
    let mut sizes = std::collections::HashMap::new();
    for change in changes {
        if !declared.contains(&change.output) || !outputs.insert(&change.output) {
            return Err("an output is not declared, or is listed twice".into());
        }
        let output = &change.output;
        let leaves: HashSet<&WorkspacePath> = change
            .files
            .iter()
            .map(|f| &f.path)
            .chain(&change.skipped)
            .collect();
        let mut present = HashSet::new();
        for path in change
            .directories
            .iter()
            .chain(change.files.iter().map(|f| &f.path))
            .chain(&change.skipped)
        {
            if !path.is_within(output) || !present.insert(path) {
                return Err(format!("{output} lists a path outside it, or twice."));
            }
            // Nothing can be inside a file or a link.
            let mut above = path.parent();
            while let Some(parent) = above.filter(|p| p.is_within(output)) {
                if leaves.contains(&parent) {
                    return Err(format!("{output} lists {path} inside a file."));
                }
                above = parent.parent();
            }
        }
        let mut removed = HashSet::new();
        for path in &change.removed {
            if !path.is_within(output) || !removed.insert(path) {
                return Err(format!("{output} lists a path outside it, or twice."));
            }
        }
        for file in &change.files {
            if file.mode & !0o777 != 0 {
                return Err(format!("{output} lists invalid permissions."));
            }
            // One content, one size: otherwise a small total could stand for many
            // copies of a large file.
            if *sizes.entry(file.digest).or_insert(file.size) != file.size {
                return Err(format!("{output} lists one content with two sizes."));
            }
            total = total.saturating_add(file.size);
        }
        entries += present.len() + removed.len();
    }
    if total > MAXIMUM_BYTES || entries > MAXIMUM_ENTRIES {
        return Err("The outputs are larger than Elsecall returns.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(text: &str) -> WorkspacePath {
        WorkspacePath::parse(text).unwrap()
    }
    fn file(text: &str) -> OutputFile {
        OutputFile {
            path: path(text),
            mode: 0o644,
            size: 1,
            digest: Digest::of(b"x"),
        }
    }
    fn change(files: &[&str], directories: &[&str]) -> Changed {
        Changed {
            output: path("out"),
            directories: directories.iter().map(|d| path(d)).collect(),
            files: files.iter().map(|f| file(f)).collect(),
            removed: Vec::new(),
            skipped: Vec::new(),
        }
    }

    #[test]
    fn refuses_untrusted_descriptions() {
        let declared = [path("out")];
        let accepted = [
            change(&["out/a", "out/d/b"], &["out/d"]),
            // Unchanged directories on the way are not listed.
            change(&["out/old/new/b"], &[]),
            change(&["out"], &[]),
            // A directory the run turned into a file, or the other way round.
            Changed {
                removed: vec![path("out/x"), path("out/x/y")],
                ..change(&["out/x"], &[])
            },
            Changed {
                removed: vec![path("out")],
                ..change(&[], &[])
            },
        ];
        for good in accepted {
            assert!(
                validate(std::slice::from_ref(&good), &declared).is_ok(),
                "{good:?}"
            );
        }
        for bad in [
            change(&["elsewhere/a"], &[]),
            change(&["out/a", "out/a"], &[]),
            change(&["out/a", "out/a/b"], &[]),
            change(&["out/a"], &["out/a"]),
            change(&["out", "out/b"], &[]),
            Changed {
                skipped: vec![path("out/link")],
                ..change(&["out/link/x"], &[])
            },
            Changed {
                removed: vec![path("elsewhere")],
                ..change(&[], &[])
            },
            Changed {
                removed: vec![path("out/a"), path("out/a")],
                ..change(&[], &[])
            },
        ] {
            assert!(
                validate(std::slice::from_ref(&bad), &declared).is_err(),
                "{bad:?}"
            );
        }
        let twice = [change(&["out/a"], &[]), change(&["out/b"], &[])];
        assert!(validate(&twice, &declared).is_err());
        let file_at = |path: &str, size: u64| OutputFile { size, ..file(path) };
        let amplified = [Changed {
            files: vec![
                file_at("out/big", 1 << 34),
                file_at("out/a", 0),
                file_at("out/b", 0),
            ],
            ..change(&[], &[])
        }];
        assert!(
            validate(&amplified, &declared).is_err(),
            "one digest, two sizes"
        );
        assert_eq!(sanitized("a\nb\u{1b}c", 3), "a\\nb…");
        let undeclared = [change(&[], &[]).with_output("other")];
        assert!(validate(&undeclared, &declared).is_err());
    }

    impl Changed {
        fn with_output(self, output: &str) -> Self {
            Changed {
                output: path(output),
                ..self
            }
        }
    }
}
