//! Which ignored files can be made again: build output and dependency folders by
//! name, and files the main checkout has too. Anything else is not recognised.
//!
//! A name only suggests who filled a folder, so it is looked through for what no
//! tool would put there. Contents are only compared; they are never kept, printed or
//! logged.
use crate::tree_walk::Entry;
use rustix::fs::FileType;
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};

/// Folders whose names only the tool that fills them uses.
const OWNED: [&str; 23] = [
    "node_modules",
    "DerivedData",
    ".build",
    ".gradle",
    ".kotlin",
    ".venv",
    ".tox",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".next",
    ".nuxt",
    ".svelte-kit",
    ".turbo",
    ".parcel-cache",
    ".vite",
    ".nyc_output",
    ".dart_tool",
    ".elixir_ls",
    ".sass-cache",
    "Pods",
    "Carthage",
];
/// Folders whose names could be anybody's, with the files one of which must be
/// beside them.
const GENERIC: [(&str, &[&str]); 13] = [
    ("Derived", &["Project.swift", "Package.swift"]),
    ("_build", &["mix.exs", "rebar.config", "dune-project"]),
    ("deps", &["mix.exs"]),
    ("target", &["Cargo.toml", "pom.xml", "build.sbt"]),
    ("venv", &["requirements.txt", "pyproject.toml", "setup.py"]),
    (
        "build",
        &[
            "package.json",
            "build.gradle",
            "build.gradle.kts",
            "CMakeLists.txt",
            "pyproject.toml",
            "setup.py",
            "pubspec.yaml",
            "Package.swift",
        ],
    ),
    (
        "dist",
        &["package.json", "pyproject.toml", "setup.py", "Cargo.toml"],
    ),
    ("out", &["package.json", "foundry.toml"]),
    (".output", &["package.json"]),
    (".cache", &["package.json"]),
    ("coverage", &["package.json"]),
    ("storybook-static", &["package.json"]),
    ("obj", &["packages.config"]),
];
/// Dependencies copied into the repository's folder, by the list a tool keeps in it.
/// Without one, somebody else put them there.
const VENDORED: [&str; 2] = ["modules.txt", "composer/installed.json"];
/// Cargo and other tools mark the caches they make with this file.
const CACHE_MARK: &str = "CACHEDIR.TAG";

/// Files tools write beside sources and can write again.
const FILES: [&str; 4] = [
    ".DS_Store",
    ".eslintcache",
    "next-env.d.ts",
    // Which of a user's schemes are shown; not the schemes.
    "xcschememanagement.plist",
];
const EXTENSIONS: [&str; 6] = ["pyc", "pyo", "o", "class", "tsbuildinfo", "xcuserstate"];
/// Files Xcode writes in every project and package it opens.
const WORKSPACES: [&str; 2] = ["project.xcworkspace", "package.xcworkspace"];
const IN_WORKSPACE: [&str; 3] = [
    "contents.xcworkspacedata",
    "xcshareddata/IDEWorkspaceChecks.plist",
    "xcshareddata/WorkspaceSettings.xcsettings",
];
/// What describes an Xcode project or workspace. It is generated where one of
/// `GENERATORS` is beside that and git ignores it.
const DESCRIPTIONS: [(&str, &str); 2] = [
    ("xcodeproj", "project.pbxproj"),
    ("xcworkspace", "contents.xcworkspacedata"),
];
const GENERATORS: [&str; 4] = [
    "Project.swift",
    "Workspace.swift",
    "Tuist.swift",
    "project.yml",
];

/// Signing material, databases and settings, which somebody can have put into a
/// folder with a common name. By extension.
const PRECIOUS: [&str; 15] = [
    "p12",
    "pfx",
    "p8",
    "pem",
    "key",
    "cer",
    "keystore",
    "jks",
    "mobileprovision",
    "provisionprofile",
    "sqlite",
    "sqlite3",
    "db",
    "dump",
    "env",
];
/// The copy of a profile in every app that is built.
const EMBEDDED: &str = "embedded.mobileprovision";

/// The largest file compared with the main checkout.
const LARGEST: u64 = 64 << 20;

/// Whether the ignored file at `path` of `checkout` is nowhere else: it cannot be made
/// again, and `main`, the main checkout, does not have the same. Unreadable is not
/// recognised.
pub(crate) fn is_own_file(checkout: &Path, main: Option<&Path>, path: &Path) -> bool {
    let full = checkout.join(path);
    let Ok(kind) = std::fs::symlink_metadata(&full) else {
        return true;
    };
    // A link holds no content of its own.
    if kind.is_symlink() {
        return false;
    }
    !is_rebuildable(&full) && !is_in_main(checkout, main, path)
}

/// Whether `main`, the main checkout, has the same file at `path` as `checkout`.
pub(crate) fn is_in_main(checkout: &Path, main: Option<&Path>, path: &Path) -> bool {
    let full = checkout.join(path);
    let size = std::fs::symlink_metadata(&full)
        .ok()
        .filter(|meta| meta.is_file());
    size.zip(main).is_some_and(|(meta, main)| {
        same_content(&full, &main.join(path), meta.len()).unwrap_or(false)
    })
}

/// How sure it is that a tool filled a folder.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Filled {
    /// Its name says so, which only that tool uses.
    ByTool,
    /// Its name and what is beside it suggest so, or a mark in it. The mark says that
    /// a tool made the folder, not that nobody put anything into it since.
    Probably,
}
impl Filled {
    /// Whether a tool fills this folder, in which nothing is tracked.
    pub(crate) fn of(folder: &Path) -> Option<Self> {
        let name = folder.file_name()?.to_str()?;
        if OWNED.contains(&name) || (name == "tmp" && folder.parent()?.ends_with(".wrangler")) {
            return Some(Filled::ByTool);
        }
        let marked = folder.join(CACHE_MARK).is_file();
        let listed = name == "vendor" && VENDORED.iter().any(|list| folder.join(list).is_file());
        let expected = GENERIC.iter().any(|(known, marks)| {
            *known == name
                && marks
                    .iter()
                    .any(|mark| folder.with_file_name(mark).exists())
        });
        (listed || marked || expected).then_some(Filled::Probably)
    }

    /// Whether no tool would have put this, an entry of a walk through `root`, into the
    /// folder it fills.
    pub(crate) fn would_not_hold(self, root: &Path, entry: &Entry<'_>) -> bool {
        let name = entry.name();
        let within = || root.join(entry.directory());
        if name.eq_ignore_ascii_case(".git") {
            return !is_package_checkout(&within());
        }
        let is_file = entry.kind() == FileType::RegularFile;
        // A bare repository has this in itself. Those in a `.git` are part of that.
        let in_git = || {
            entry
                .directory()
                .components()
                .any(|c| c.as_os_str() == ".git")
        };
        if is_file && name == "HEAD" && !in_git() {
            let repository = within();
            return repository.join("objects").is_dir()
                && repository.join("refs").is_dir()
                && !is_in(&repository, "repositories");
        }
        let extension = extension(Path::new(name)).map(str::to_lowercase);
        self == Filled::Probably
            && is_file
            && name != EMBEDDED
            && (extension.is_some_and(|e| PRECIOUS.contains(&e.as_str()))
                || name.as_encoded_bytes().starts_with(b".env"))
    }
}

fn is_rebuildable(file: &Path) -> bool {
    let Some(name) = file.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let in_workspace = || {
        WORKSPACES.iter().any(|workspace| {
            let mut inside = IN_WORKSPACE.iter();
            inside.any(|known| file.ends_with(Path::new(workspace).join(known)))
        })
    };
    let generated = || {
        file.parent().is_some_and(|project| {
            let mut described = DESCRIPTIONS.iter();
            let mut generators = GENERATORS.iter();
            described.any(|(kind, known)| *known == name && extension(project) == Some(kind))
                && generators.any(|generator| project.with_file_name(generator).exists())
        })
    };
    FILES.contains(&name)
        || extension(file).is_some_and(|e| EXTENSIONS.contains(&e))
        || in_workspace()
        || generated()
}

fn extension(path: &Path) -> Option<&str> {
    path.extension().and_then(|extension| extension.to_str())
}

/// Whether a package manager made the checkout at `package`: SwiftPM in
/// `.build/checkouts/<package>` or Xcode's `SourcePackages/checkouts/<package>`, or Mix
/// in `deps/<package>`, when its lock says that the package comes from git.
fn is_package_checkout(package: &Path) -> bool {
    let named = package.file_name().and_then(|name| name.to_str());
    let Some((name, checkouts)) = named.zip(package.parent()) else {
        return false;
    };
    is_in(package, "checkouts")
        || (checkouts.ends_with("deps")
            && std::fs::read_to_string(checkouts.with_file_name("mix.lock"))
                .is_ok_and(|lock| lock.contains(&format!("\"{name}\": {{:git,"))))
}

/// Whether this is directly in the folder of this name that SwiftPM or Xcode keeps
/// packages in: their checkouts, and the bare repositories those are made from.
fn is_in(package: &Path, folder: &str) -> bool {
    package.parent().is_some_and(|parent| {
        parent.ends_with(Path::new(".build").join(folder))
            || parent.ends_with(Path::new("SourcePackages").join(folder))
    })
}

fn same_content(one: &Path, other: &Path, length: u64) -> io::Result<bool> {
    let meta = std::fs::symlink_metadata(other)?;
    if !meta.is_file() || meta.len() != length || length > LARGEST {
        return Ok(false);
    }
    let (mut one, mut other) = (File::open(one)?, File::open(other)?);
    let (mut a, mut b) = (vec![0; 64 * 1024], vec![0; 64 * 1024]);
    let mut left = length;
    while left > 0 {
        let take = left.min(a.len() as u64) as usize;
        one.read_exact(&mut a[..take])?;
        other.read_exact(&mut b[..take])?;
        if a[..take] != b[..take] {
            return Ok(false);
        }
        left -= take as u64;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktrees::{
        accounts::{Found, settle},
        activity,
        contents::Status,
        index::Index,
        inventory::Inventory,
        judgment::Cause,
    };
    use elsecall_contract::scheduling_model::timestamp::Timestamp;
    use elsecall_host::cancellation::Cancellation;
    use rustix::fs::Stat;
    use std::{
        fs,
        path::{Path, PathBuf},
        time::Duration,
    };

    struct Checkouts {
        _dir: tempfile::TempDir,
        main: PathBuf,
        worktree: PathBuf,
    }
    fn checkouts() -> Checkouts {
        let dir = tempfile::tempdir().unwrap();
        let (main, worktree) = (dir.path().join("main"), dir.path().join("worktree"));
        fs::create_dir(&main).unwrap();
        fs::create_dir(&worktree).unwrap();
        Checkouts {
            _dir: dir,
            main,
            worktree,
        }
    }
    fn write(root: &Path, file: &str, content: &str) {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
    /// Walks through a checkout in which nothing is tracked and `path` is ignored.
    fn own_in(
        root: &Path,
        main: Option<&Path>,
        path: &str,
        work: &Cancellation,
    ) -> Result<Option<PathBuf>, Cause> {
        let index = Index::default();
        let mut inventory = Inventory::new(root, [(root, &index)]);
        let later = Timestamp::now().after(Duration::from_secs(60));
        let mut note =
            |entry: &Entry<'_>, stat: &Stat, device: u64| inventory.note(entry, stat, device);
        activity::files(root, later, &Cancellation::default(), &mut note).unwrap();
        let noted = inventory.noted().remove(0);
        let found = Found {
            root,
            main,
            index: &index,
            noted: &noted,
        };
        let status = Status {
            ignored: vec![path.into()],
            ..Default::default()
        };
        Ok(settle(&found, &status, work)?.own.into_iter().next())
    }
    impl Checkouts {
        fn holds(&self, file: &str) {
            write(&self.worktree, file, "x");
        }
        /// What is the worktree's own in an ignored path.
        fn own(&self, path: &str) -> Option<PathBuf> {
            let work = Cancellation::default();
            own_in(&self.worktree, Some(&self.main), path, &work).unwrap()
        }
        fn replaceable(&self, path: &str) -> bool {
            self.own(path).is_none()
        }
    }

    #[test]
    fn a_file_is_replaceable_only_while_the_main_checkout_has_the_same() {
        let c = checkouts();
        write(&c.worktree, ".env", "KEY=one");
        assert!(!c.replaceable(".env"), "missing from the main checkout");
        write(&c.main, ".env", "KEY=two");
        assert!(!c.replaceable(".env"), "same length, other content");
        write(&c.main, ".env", "KEY=one");
        assert!(c.replaceable(".env"));
        let alone = own_in(&c.worktree, None, ".env", &Cancellation::default());
        assert!(alone.unwrap().is_some(), "bare");
        assert!(!c.replaceable("gone"), "unreadable is not recognised");
        let late = Cancellation::within(Duration::ZERO);
        let late = own_in(&c.worktree, Some(&c.main), ".env", &late);
        assert_eq!(late, Err(Cause::TimedOut));
    }

    #[test]
    fn build_output_is_recognised_by_name_and_by_what_is_beside_it() {
        let c = checkouts();
        for file in [
            "node_modules/a.js",
            "app/DerivedData/a.db",
            "target/a",
            "build/a",
            "notes/a",
            "vendor/lib/a.go",
        ] {
            c.holds(file);
        }
        assert!(c.replaceable("node_modules"));
        assert!(c.replaceable("app/DerivedData"));
        assert!(!c.replaceable("target"), "nothing here builds into it");
        c.holds("Cargo.toml");
        assert!(c.replaceable("target"));
        assert!(!c.replaceable("build"));
        c.holds("go.mod");
        assert_eq!(c.own("vendor"), Some("vendor/lib/a.go".into()), "by hand");
        c.holds("vendor/modules.txt");
        assert!(c.replaceable("vendor"));
        assert!(!c.replaceable("notes"));
        c.holds("notes/CACHEDIR.TAG");
        assert!(c.replaceable("notes"));
    }

    #[test]
    fn a_repository_inside_a_folder_tools_fill_is_somebodys_own() {
        let c = checkouts();
        c.holds("node_modules/a/index.js");
        c.holds(".build/checkouts/kit/.git/HEAD");
        c.holds("DerivedData/App/SourcePackages/checkouts/kit/.git/HEAD");
        c.holds("mix.exs");
        write(
            &c.worktree,
            "mix.lock",
            r#"%{"kit": {:git, "https://example.com/kit"}}"#,
        );
        c.holds("deps/kit/.git/HEAD");
        for path in ["node_modules", ".build", "DerivedData", "deps"] {
            assert!(c.replaceable(path), "{path}");
        }
        for repository in [
            "node_modules/mine/.git",
            ".build/mine/.git",
            "DerivedData/checkouts/mine/.git",
            "deps/mine/.git",
        ] {
            c.holds(&format!("{repository}/HEAD"));
            let folder = repository.split('/').next().unwrap();
            assert_eq!(c.own(folder), Some(repository.into()));
        }
    }

    #[test]
    fn a_bare_repository_inside_a_folder_tools_fill_is_somebodys_own() {
        let c = checkouts();
        let bare = |at: &str| {
            for part in ["HEAD", "objects/x", "refs/x"] {
                c.holds(&format!("{at}/{part}"));
            }
        };
        // SwiftPM makes its checkouts from these.
        bare(".build/repositories/kit-1a2b");
        bare("DerivedData/App/SourcePackages/repositories/kit-1a2b");
        c.holds(".build/checkouts/kit/.git/HEAD");
        c.holds(".build/checkouts/kit/.git/objects/x");
        c.holds(".build/checkouts/kit/.git/refs/x");
        c.holds("node_modules/head/HEAD");
        for path in ["node_modules", ".build", "DerivedData"] {
            assert!(c.replaceable(path), "{path}");
        }
        for repository in [
            "node_modules/mine.git",
            ".build/mine",
            "DerivedData/repositories/x",
        ] {
            bare(repository);
            let folder = repository.split('/').next().unwrap();
            assert_eq!(c.own(folder), Some(format!("{repository}/HEAD").into()));
        }
    }

    #[test]
    fn signing_files_and_databases_are_nobodys_build_output() {
        for file in [
            "build/release.p12",
            "build/deep/Upload.KEY",
            "build/data.sqlite",
            "build/.env.local",
        ] {
            let c = checkouts();
            c.holds("package.json");
            c.holds("build/index.js");
            c.holds("build/App.app/embedded.mobileprovision");
            assert!(c.replaceable("build"));
            c.holds(file);
            assert_eq!(c.own("build"), Some(file.into()));
        }
        // A mark does not vouch for them either, as in Cargo's own folder.
        for file in ["target/data.sqlite", "target/.env", "cache/release.p12"] {
            let c = checkouts();
            c.holds("Cargo.toml");
            let folder = file.split('/').next().unwrap();
            c.holds(&format!("{folder}/CACHEDIR.TAG"));
            c.holds(&format!("{folder}/debug/app"));
            assert!(c.replaceable(folder), "{folder}");
            c.holds(file);
            assert_eq!(c.own(folder), Some(file.into()));
        }
    }

    #[test]
    fn what_people_make_in_tools_folders_is_their_own() {
        let c = checkouts();
        for beside in ["wrangler.toml", "go.mod", "Package.swift", "Project.swift"] {
            c.holds(beside);
        }
        for file in [
            ".wrangler/tmp/bundle/a.js",
            ".swiftpm/xcode/package.xcworkspace/contents.xcworkspacedata",
            "App.xcodeproj/project.pbxproj",
            "App.xcworkspace/contents.xcworkspacedata",
            "App.xcodeproj/project.xcworkspace/contents.xcworkspacedata",
            "App.xcodeproj/xcuserdata/me.xcuserdatad/xcschemes/xcschememanagement.plist",
        ] {
            c.holds(file);
        }
        for path in [".wrangler", ".swiftpm", "App.xcodeproj", "App.xcworkspace"] {
            assert!(c.replaceable(path), "{path}");
        }
        for file in [
            ".wrangler/state/v3/d1/db.sqlite",
            ".swiftpm/configuration/mirrors.json",
            "App.xcodeproj/xcuserdata/me.xcuserdatad/xcschemes/Mine.xcscheme",
            "bin/deploy.sh",
        ] {
            c.holds(file);
            let folder = file.split('/').next().unwrap();
            assert_eq!(c.own(folder), Some(file.into()));
        }
        c.holds("lib/Kit.xcodeproj/project.pbxproj");
        assert!(!c.replaceable("lib"), "nothing generates it");
    }

    #[test]
    fn a_folder_is_replaceable_only_if_all_of_it_is() {
        let c = checkouts();
        for root in [&c.main, &c.worktree] {
            write(root, "local/deep/same", "x");
        }
        c.holds("local/__pycache__/m");
        std::os::unix::fs::symlink("/anywhere", c.worktree.join("local/link")).unwrap();
        assert!(c.replaceable("local"));
        c.holds("local/deep/own");
        assert_eq!(c.own("local"), Some("local/deep/own".into()));
    }
}
