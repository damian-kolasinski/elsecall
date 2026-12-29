//! Git LFS: git records a pointer, and the content is kept beside the repository's objects
//! until it is asked for or pushed.
use super::judgment::Cause;
use elsecall_host::cancellation::Cancellation;
use sha2::{Digest, Sha256};
use std::{fs::File, io::Read, path::Path};

/// What git recorded in place of a large file.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Pointer {
    /// The content's SHA-256.
    content: String,
    size: u64,
}
impl Pointer {
    /// The specification says that they are shorter than this.
    pub(crate) const LONGEST: usize = 1024;

    pub(crate) fn read(recorded: &[u8]) -> Option<Self> {
        let recorded = std::str::from_utf8(recorded).ok()?;
        let named = |name: &str| recorded.lines().find_map(|line| line.strip_prefix(name));
        let version = recorded.strip_prefix("version ")?;
        if ![
            "https://git-lfs.github.com/spec/",
            "https://hawser.github.com/spec/",
        ]
        .iter()
        .any(|known| version.starts_with(known))
        {
            return None;
        }
        let content = named("oid sha256:")?;
        let is_name = content.len() == 64 && content.bytes().all(|b| b.is_ascii_hexdigit());
        Some(Self {
            content: is_name.then(|| content.to_ascii_lowercase())?,
            size: named("size ")?.parse().ok()?,
        })
    }

    /// Whether `file` is that content, and it is also kept in `lasting`, a git directory
    /// that stays when the worktree goes. Whether a remote has it is not asked.
    pub(crate) fn is_kept(
        &self,
        file: &Path,
        lasting: Option<&Path>,
        work: &Cancellation,
    ) -> Result<bool, Cause> {
        let Some(lasting) = lasting else {
            return Ok(false);
        };
        let object = lasting
            .join("lfs/objects")
            .join(&self.content[..2])
            .join(&self.content[2..4])
            .join(&self.content);
        let has_its_size = |path: &Path| {
            std::fs::symlink_metadata(path)
                .is_ok_and(|meta| meta.is_file() && meta.len() == self.size)
        };
        // The stored one can be damaged.
        Ok(has_its_size(&object)
            && has_its_size(file)
            && self.is_in(file, work)?
            && self.is_in(&object, work)?)
    }

    fn is_in(&self, file: &Path, work: &Cancellation) -> Result<bool, Cause> {
        let mut file = File::open(file).map_err(|_| Cause::Unreadable)?;
        let mut hash = Sha256::new();
        let mut buffer = vec![0; 256 * 1024];
        loop {
            if work.is_over() {
                return Err(Cause::TimedOut);
            }
            match file.read(&mut buffer).map_err(|_| Cause::Unreadable)? {
                0 => break,
                read => hash.update(&buffer[..read]),
            }
        }
        Ok(format!("{:x}", hash.finalize()) == self.content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_whole_pointer_is_one() {
        let content = "ab".repeat(32);
        let pointer = |version: &str, content: &str, size: &str| {
            let text = format!("version {version}\noid sha256:{content}\nsize {size}\n");
            Pointer::read(text.as_bytes())
        };
        let version = "https://git-lfs.github.com/spec/v1";
        let read = pointer(version, &content, "12").unwrap();
        assert_eq!((read.content.as_str(), read.size), (content.as_str(), 12));
        assert!(pointer("https://example.com/spec/v1", &content, "12").is_none());
        assert!(pointer(version, "../../x", "12").is_none());
        assert!(pointer(version, &content, "large").is_none());
        assert!(Pointer::read(b"").is_none());
    }
}
