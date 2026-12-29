//! Whether tracked files hold what git recorded of them.
//!
//! git takes a file whose size and times are those in its index for unchanged and does
//! not read it. When the file was added, a filter can have left out a part of it, such
//! as a notebook's output or a secret, and what git recorded is then not what is on
//! disk, whatever the attributes say by now. So git compares every file with an index
//! that has no sizes and times, and without the filters.
use super::{
    contents::Checkout, judgment::Cause, large_files::Pointer, reading_git::ReadingGit,
    rebuildable::is_in_main, scratch::Scratch,
};
use std::{
    collections::HashSet,
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

/// How many objects are asked for at once; the answer has to fit.
const AT_ONCE: usize = 4_000;

/// The files git takes for text because the attributes say so, whatever is in them.
const CALLED_TEXT: [&str; 6] = [
    ":(attr:text)",
    ":(attr:eol=lf)",
    ":(attr:eol=crlf)",
    // Their older names, and one that git takes without documenting it.
    ":(attr:crlf)",
    ":(attr:crlf=input)",
    ":(attr:text=input)",
];

/// Encodings in which no text looks like one to git, by how their names begin.
const WIDE: [&str; 5] = ["utf-16", "utf16", "utf-32", "utf32", "ucs"];

/// The files whose content is not the recorded one.
#[derive(Default)]
pub(crate) struct Differing {
    /// Deleting them loses nothing all the same: git compared them after converting
    /// them, or recorded where Git LFS keeps their content.
    pub(crate) harmless: HashSet<PathBuf>,
    /// Those with content of their own.
    pub(crate) own: Vec<PathBuf>,
}

struct Entry {
    path: PathBuf,
    recorded: String,
    /// It is a file as before, not a link or an executable now.
    alike: bool,
}

pub(crate) fn differing(checkout: &Checkout<'_>) -> Result<Differing, Cause> {
    let (git, root) = (&checkout.of.git, &checkout.of.root);
    let mut found = Differing::default();
    if checkout.of.index.recorded.is_empty() {
        return Ok(found);
    }
    let asking = Asking {
        git,
        scratch: Scratch::new().map_err(|_| Cause::Unreadable)?,
    };
    let entries = asking.entries(&checkout.of.index.recorded)?;
    let seen: HashSet<_> = entries.iter().map(|entry| entry.path.clone()).collect();
    let mut no_text = asking.no_text()?;
    no_text.retain(|entry| !seen.contains(&entry.path));
    let pointers = asking.pointers(&entries)?;
    let mut left = Vec::new();
    for (entry, pointer) in entries.into_iter().zip(pointers) {
        let is_kept = |pointer: Pointer| {
            let file = root.join(&entry.path);
            pointer.is_kept(&file, checkout.lasting, git.cancellation())
        };
        if entry.alike && pointer.map(is_kept).transpose()?.unwrap_or(false) {
            found.harmless.insert(entry.path);
        } else {
            left.push(entry);
        }
    }
    let (mut alike, mut others): (Vec<_>, Vec<_>) = left.into_iter().partition(|entry| entry.alike);
    alike.extend(no_text);
    let names = asking.names(root, &alike)?;
    for (entry, name) in alike.into_iter().zip(names) {
        if entry.recorded == name {
            found.harmless.insert(entry.path);
        } else {
            others.push(entry);
        }
    }
    for Entry { path, .. } in others {
        if git.cancellation().is_over() {
            return Err(Cause::TimedOut);
        }
        if !is_in_main(root, checkout.main, &path) {
            found.own.push(path);
        }
    }
    found.own.sort();
    Ok(found)
}

struct Asking<'a> {
    git: &'a ReadingGit,
    scratch: Scratch,
}
impl Asking<'_> {
    fn reading(&self, question: &[&str], input: &[u8]) -> Result<Vec<u8>, Cause> {
        let input = self.scratch.input("input", input);
        self.git
            .reading(question, input.map_err(|_| Cause::Unreadable)?)
    }

    /// The files that differ from `recorded`, an index's entries.
    fn entries(&self, recorded: &[u8]) -> Result<Vec<Entry>, Cause> {
        let git = self.git.with_index(&self.scratch.path().join("index"));
        let recorded = self.scratch.input("recorded", recorded);
        git.reading(
            &["update-index", "-z", "--index-info"],
            recorded.map_err(|_| Cause::Unreadable)?,
        )?;
        // This reads the files. It says "no" when one differs.
        git.long_question(&["update-index", "-q", "--ignore-submodules", "--refresh"])?;
        let listed = git.long_output(&["diff-files", "-z", "--ignore-submodules=all"])?;
        entries(&listed).ok_or(Cause::CommandFailed)
    }

    /// The files that are no text although the attributes say so. git took bytes out of
    /// them for line ends when they were added, and sees no difference.
    fn no_text(&self) -> Result<Vec<Entry>, Cause> {
        let mut question = vec!["ls-files", "-s", "--eol", "-z", "--"];
        question.extend(CALLED_TEXT);
        let listed = self.git.long_output(&question)?;
        let mut entries = no_text(&listed).ok_or(Cause::CommandFailed)?;
        if entries.is_empty() {
            return Ok(entries);
        }
        // Text in such an encoding is compared after converting it. In any other, and
        // in those that git ignores, a file that is no text can have lost bytes.
        let mut asked = Vec::new();
        for entry in &entries {
            asked.extend(entry.path.as_os_str().as_bytes());
            asked.push(0);
        }
        let question = ["check-attr", "-z", "--stdin", "working-tree-encoding"];
        let answer = self.reading(&question, &asked)?;
        let wide = wide(&answer, entries.len()).ok_or(Cause::CommandFailed)?;
        let mut wide = wide.into_iter();
        entries.retain(|_| wide.next() == Some(false));
        Ok(entries)
    }

    /// Which of the recorded contents stand for one that Git LFS keeps.
    fn pointers(&self, entries: &[Entry]) -> Result<Vec<Option<Pointer>>, Cause> {
        let mut pointers = Vec::with_capacity(entries.len());
        for entries in entries.chunks(AT_ONCE) {
            let asked: String = entries.iter().map(|e| e.recorded.clone() + "\n").collect();
            let sizes = self.reading(
                &["cat-file", "--batch-check=%(objectsize)"],
                asked.as_bytes(),
            )?;
            let sizes = String::from_utf8(sizes).map_err(|_| Cause::CommandFailed)?;
            let small: Vec<bool> = sizes
                .lines()
                // One that is missing has no size.
                .map(|size| {
                    size.parse()
                        .is_ok_and(|size: usize| size <= Pointer::LONGEST)
                })
                .collect();
            if small.len() != entries.len() {
                return Err(Cause::CommandFailed);
            }
            let asked = entries.iter().zip(&small).filter(|(_, small)| **small);
            let asked: String = asked.map(|(e, _)| e.recorded.clone() + "\n").collect();
            let answer = self.reading(&["cat-file", "--batch=%(objectsize)"], asked.as_bytes())?;
            let mut rest = answer.as_slice();
            for small in small {
                pointers.push(if small {
                    Pointer::read(object(&mut rest).ok_or(Cause::CommandFailed)?)
                } else {
                    None
                });
            }
        }
        Ok(pointers)
    }

    /// What git would call the files' content as it is on disk.
    fn names(&self, root: &Path, entries: &[Entry]) -> Result<Vec<String>, Cause> {
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let mut asked = Vec::new();
        for entry in entries {
            asked.extend(quoted(root.join(&entry.path).as_os_str().as_bytes()));
            asked.push(b'\n');
        }
        let names = self.reading(&["hash-object", "--no-filters", "--stdin-paths"], &asked)?;
        let names = String::from_utf8(names).map_err(|_| Cause::CommandFailed)?;
        let names: Vec<_> = names.lines().map(str::to_owned).collect();
        (names.len() == entries.len())
            .then_some(names)
            .ok_or(Cause::CommandFailed)
    }
}

/// Reads `:<mode> <mode> <object> <object> <status>`, each with a path after it.
fn entries(listed: &[u8]) -> Option<Vec<Entry>> {
    let mut entries = Vec::new();
    let mut parts = listed.split(|b| *b == 0).filter(|part| !part.is_empty());
    while let Some(what) = parts.next() {
        let path = OsStr::from_bytes(parts.next()?);
        let what = std::str::from_utf8(what.strip_prefix(b":")?).ok()?;
        let [was, is, recorded, _, status] = what.split(' ').collect::<Vec<_>>()[..] else {
            return None;
        };
        // What is not there has nothing to lose, and git itself sees a conflict.
        if !matches!(status, "D" | "U") {
            entries.push(Entry {
                path: path.into(),
                recorded: recorded.to_owned(),
                alike: was == is && was.starts_with("100"),
            });
        }
    }
    Some(entries)
}

/// Reads `<mode> <object> <stage>\ti/<kind> w/<kind> attr/<attributes>\t<path>`.
fn no_text(listed: &[u8]) -> Option<Vec<Entry>> {
    let mut entries = Vec::new();
    for entry in listed.split(|b| *b == 0).filter(|entry| !entry.is_empty()) {
        let mut parts = entry.splitn(3, |b| *b == b'\t');
        let what = std::str::from_utf8(parts.next()?).ok()?;
        let kinds = std::str::from_utf8(parts.next()?).ok()?;
        let path = OsStr::from_bytes(parts.next()?);
        if kinds.split_whitespace().nth(1)? == "w/-text" {
            entries.push(Entry {
                path: path.into(),
                recorded: what.split(' ').nth(1)?.to_owned(),
                alike: true,
            });
        }
    }
    Some(entries)
}

/// Reads `<path>`, `working-tree-encoding` and its value for each of `count` files:
/// whether it is one of the wide ones.
fn wide(answer: &[u8], count: usize) -> Option<Vec<bool>> {
    let parts: Vec<_> = answer.strip_suffix(b"\0")?.split(|b| *b == 0).collect();
    let is_wide = |value: &[u8]| {
        let name = value.to_ascii_lowercase();
        WIDE.iter().any(|wide| name.starts_with(wide.as_bytes()))
    };
    let (files, rest) = parts.as_chunks::<3>();
    (rest.is_empty() && files.len() == count)
        .then(|| files.iter().map(|[_, _, value]| is_wide(value)).collect())
}

/// The next object in `git cat-file --batch=%(objectsize)`.
fn object<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let line = rest.iter().position(|b| *b == b'\n')?;
    let size: usize = std::str::from_utf8(&rest[..line]).ok()?.parse().ok()?;
    let content = rest.get(line + 1..line + 1 + size)?;
    *rest = rest.get(line + 2 + size..)?;
    Some(content)
}

/// A path as git reads it in a list with one on each line.
fn quoted(path: &[u8]) -> Vec<u8> {
    let mut quoted = vec![b'"'];
    for byte in path {
        match byte {
            b'\n' => quoted.extend(b"\\n"),
            b'"' | b'\\' => quoted.extend([b'\\', *byte]),
            _ => quoted.push(*byte),
        }
    }
    quoted.push(b'"');
    quoted
}

#[cfg(test)]
#[path = "recorded_tests.rs"]
mod tests;
