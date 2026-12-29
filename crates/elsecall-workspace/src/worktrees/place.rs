//! Folders and files as the system itself knows them, so that the names different
//! tools wrote down can be compared: through links, in any letter case, and with or
//! without the prefix of the volume they are on.
use std::{
    ffi::{OsStr, OsString},
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Component, Path, PathBuf},
};

/// Where the volume with the user's files is mounted; `/Users` is a way into it.
const DATA_VOLUME: &str = "/System/Volumes/Data";
/// How many links to something missing are followed, which can lead in circles.
const LINKS: usize = 32;
/// The most paths looked for in one text.
const MENTIONS: usize = 1_000;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Place(PathBuf);
impl Place {
    /// The place `path` leads to. What does not exist keeps its name below the last
    /// folder that does.
    pub fn of(path: &Path) -> Self {
        let plain = normalized(path);
        let mut missing: Vec<OsString> = Vec::new();
        // `..` after a link leaves the folder it leads to, so ask with it first.
        let mut found = path.canonicalize();
        let mut at = plain.clone();
        let mut followed = 0;
        loop {
            if let Ok(found) = found {
                let mut place = without_volume(found);
                place.extend(missing.iter().rev());
                return Self(place);
            }
            let (Some(parent), Some(name)) = (at.parent(), at.file_name()) else {
                return Self(plain);
            };
            // A link to something that is not there still says where that would be.
            at = match std::fs::read_link(&at) {
                Ok(target) if followed < LINKS => {
                    followed += 1;
                    let from = parent.canonicalize().unwrap_or_else(|_| parent.to_owned());
                    normalized(&from.join(target))
                }
                _ => {
                    missing.push(name.to_owned());
                    parent.to_owned()
                }
            };
            found = at.canonicalize();
        }
    }
    /// A path the kernel gave, which is such a place already.
    pub fn known(path: PathBuf) -> Self {
        Self(path)
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
    /// Whether `other` is this folder or inside it.
    pub fn holds(&self, other: &Place) -> bool {
        other.0.starts_with(&self.0)
    }
}

fn without_volume(path: PathBuf) -> PathBuf {
    let Ok(rest) = path.strip_prefix(DATA_VOLUME) else {
        return path;
    };
    let short = Path::new("/").join(rest);
    let file = |path: &Path| path.metadata().map(|meta| (meta.dev(), meta.ino())).ok();
    match (file(&path), file(&short)) {
        (Some(a), Some(b)) if a == b => short,
        _ => path,
    }
}

/// `path` with `.` and `..` resolved by name alone.
pub(crate) fn normalized(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                plain.pop();
            }
            Component::CurDir => (),
            part => plain.push(part),
        }
    }
    plain
}

/// The places a command's argument or a configuration file leads to by absolute
/// path: as a whole, and by each word of it.
pub(crate) fn mentioned(text: &[u8]) -> Vec<Place> {
    let delimiter = |b: &u8| {
        b.is_ascii_whitespace()
            || matches!(b, b'"' | b'\'' | b'=' | b':' | b',' | b';' | b'<')
            || matches!(b, b'>' | b'(' | b')' | b'|' | b'&' | b'@')
    };
    let whole = std::iter::once(text).filter(|text| text.len() <= libc::PATH_MAX as usize);
    whole
        .chain(text.split(delimiter))
        .filter(|word| word.len() > 1 && word[0] == b'/')
        .take(MENTIONS)
        .map(|word| Place::of(Path::new(OsStr::from_bytes(word))))
        .collect()
}

/// Whether `text` spells out `folder` or something inside it. Finds what
/// [`mentioned`] cannot take apart, such as a path with spaces inside a longer text.
pub(crate) fn spelled(text: &[u8], folder: &Path) -> bool {
    let needle = folder.as_os_str().as_bytes();
    if needle.len() < 2 {
        return false;
    }
    let mut from = 0;
    while let Some(at) = find(&text[from..], needle) {
        let end = from + at + needle.len();
        // `/w/fix` is not named by `/w/fix-2`.
        if text
            .get(end)
            .is_none_or(|b| !b.is_ascii_alphanumeric() && !matches!(b, b'-' | b'_' | b'.'))
        {
            return true;
        }
        from = end;
    }
    false
}

fn find(text: &[u8], needle: &[u8]) -> Option<usize> {
    text.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_folder_is_the_same_place_by_any_of_its_names() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let folder = root.join("Work");
        std::fs::create_dir_all(folder.join("src")).unwrap();
        symlink(&folder, root.join("alias")).unwrap();
        symlink("alias/src", root.join("deep")).unwrap();
        symlink("alias/gone", root.join("dangling")).unwrap();
        symlink("circle", root.join("circle")).unwrap();
        let place = Place::of(&folder);
        let volume = Path::new(DATA_VOLUME).join(folder.strip_prefix("/").unwrap());
        for inside in [
            folder.join("src"),
            root.join("alias/src/new/file"),
            root.join("deep"),
            root.join("deep/../src"),
            root.join("dangling/file"),
            root.join("other/../Work"),
            volume,
        ] {
            assert!(place.holds(&Place::of(&inside)), "{inside:?}");
        }
        // The volume a Mac starts from ignores letter case.
        if root.join("wORK").exists() {
            assert!(place.holds(&Place::of(&root.join("wORK/SRC/x"))));
        }
        assert_eq!(Place::of(&root.join("circle")).path(), root.join("circle"));
        for outside in [root.join("Work2"), root.clone(), root.join("alias/..")] {
            assert!(!place.holds(&Place::of(&outside)), "{outside:?}");
        }
    }

    #[test]
    fn a_text_mentions_places_through_links() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("w")).unwrap();
        symlink(root.join("w"), root.join("alias")).unwrap();
        let place = Place::of(&root.join("w"));
        let at = root.display();
        for text in [
            format!("{at}/alias"),
            format!("--config={at}/alias/a.json"),
            format!("cd '{at}/alias' && make"),
        ] {
            let mentioned = mentioned(text.as_bytes());
            assert!(mentioned.iter().any(|m| place.holds(m)), "{text}");
        }
        assert!(mentioned(b"make -j 8 relative/path").is_empty());
    }

    #[test]
    fn a_text_spells_out_a_folder_only_as_a_whole_name() {
        let folder = Path::new("/w/fix it");
        for text in ["cd /w/fix it", "x --at=/w/fix it/src/a.rs", "'/w/fix it' y"] {
            assert!(spelled(text.as_bytes(), folder), "{text}");
        }
        for text in ["/w/fix it-2", "/w/fix its", "/w/fix", "/w/fix it.old"] {
            assert!(!spelled(text.as_bytes(), folder), "{text}");
        }
        assert!(spelled(b"/w/fix it-2 /w/fix it", folder));
    }
}
