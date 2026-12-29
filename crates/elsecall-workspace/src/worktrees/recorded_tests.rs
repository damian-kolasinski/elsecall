//! Content git was told to leave out, in whole reports.
use crate::worktrees::{judgment::Outcome, recorded::*, test_mac::*};
use std::{fs, time::UNIX_EPOCH};

const KIT: &str = "vendor/kit";

/// Writes a script that git runs as a filter.
fn filter(mac: &Mac, name: &str, script: &str) {
    let file = mac.outside().join(name);
    fs::write(&file, script).unwrap();
    let run = format!("/bin/sh '{}'", file.display());
    git(
        &mac.main,
        &["config", &format!("filter.{name}.clean"), &run],
    );
}
/// Writes a file and adds it, long enough after for git not to read it again.
fn add(checkout: &Path, file: &str, content: &str) {
    let path = checkout.join(file);
    fs::write(&path, content).unwrap();
    let file_ = fs::File::options().write(true).open(&path).unwrap();
    file_.set_modified(UNIX_EPOCH + DAY).unwrap();
    git(checkout, &["add", file]);
}
/// Has Git LFS's filter, stood in for, record `pointer` for a large file.
fn add_large_file(mac: &Mac, kit: &Path, pointer: &str) {
    let recorded = mac.outside().join("pointer");
    fs::write(&recorded, pointer).unwrap();
    let print = format!("cat '{}'; true", recorded.display());
    git(kit, &["config", "filter.lfs.clean", &print]);
    let attributes = git(kit, &["rev-parse", "--git-path", "info/attributes"]);
    let attributes = kit.join(attributes);
    fs::create_dir_all(attributes.parent().unwrap()).unwrap();
    fs::write(attributes, "*.png filter=lfs\n").unwrap();
    add(kit, "a.png", "a large picture\n");
}
/// git, asked as anybody would, has nothing to say.
fn is_clean(checkout: &Path) {
    assert_eq!(git(checkout, &["status", "--porcelain", "-uall"]), "");
}
fn push(mac: &Mac) {
    git(&mac.main, &["push", "-q", "origin", "main"]);
}
/// The files of the only loss.
fn named(mac: &Mac, path: &Path) -> serde_json::Value {
    let report = mac.report();
    assert_eq!(found(&report, path), ["unrecorded_content"]);
    assert_eq!(judged(&report, path).outcome, Outcome::NeedsDecision);
    let reason = serde_json::to_value(&judged(&report, path).reasons[0]).unwrap();
    assert!(!reason.to_string().contains("secret"), "never its content");
    assert_eq!(
        reason["files"],
        reason["examples"].as_array().unwrap().len()
    );
    reason["examples"].clone()
}

#[test]
fn what_a_filter_left_out_is_only_on_disk() {
    let mac = mac();
    filter(&mac, "strip", "grep -v secret; true\n");
    let attributes = "*.ipynb filter=strip\nsettings.txt filter=strip\n";
    commit(&mac.main, ".gitattributes", attributes);
    commit(&mac.main, "a.ipynb", "code\n");
    commit(&mac.main, "settings.txt", "one\n");
    push(&mac);
    let [clean, notebook, settings, later] =
        ["clean", "notebook", "settings", "later"].map(|name| mac.worktree(name));
    add(&notebook, "a.ipynb", "code\nsecret output\n");
    add(&settings, "settings.txt", "one\nsecret=1\n");
    // The attributes no longer say so, but it is still not what git has.
    add(&later, "a.ipynb", "code\nsecret output\n");
    commit(&mac.main, ".gitattributes", "\n");
    push(&mac);
    git(&later, &["merge", "-q", "--ff-only", "main"]);
    for path in [&clean, &notebook, &settings, &later] {
        is_clean(path);
    }
    assert!(found(&mac.report(), &clean).is_empty());
    assert_eq!(named(&mac, &notebook), serde_json::json!(["a.ipynb"]));
    assert_eq!(named(&mac, &settings), serde_json::json!(["settings.txt"]));
    assert_eq!(named(&mac, &later), serde_json::json!(["a.ipynb"]));
    // With this, git marks what it adds to an index as not to be looked at.
    git(&mac.main, &["config", "core.ignoreStat", "true"]);
    assert_eq!(named(&mac, &notebook), serde_json::json!(["a.ipynb"]));
    // As with ignored files, the main checkout can have it too.
    fs::write(mac.main.join("settings.txt"), "one\nsecret=1\n").unwrap();
    assert!(found(&mac.report(), &settings).is_empty());
}

#[test]
fn what_a_filter_left_out_in_a_submodule_is_found() {
    let mac = mac();
    let kit = mac.outside().join("kit");
    fs::create_dir(&kit).unwrap();
    git(&kit, &["init", "-q", "-b", "main"]);
    commit(&kit, ".gitattributes", "*.ipynb filter=strip\n");
    commit(&kit, "a.ipynb", "code\n");
    // The pointer to "a large picture", as Git LFS writes it.
    let content = "e065b3974a992618da899205c2ae7de5c447e295a598de0055bbc035bbda4c61";
    let pointer =
        format!("version https://git-lfs.github.com/spec/v1\noid sha256:{content}\nsize 16\n");
    commit(&kit, "a.png", &pointer);
    let kit = kit.to_str().unwrap();
    git(&mac.main, &["submodule", "--quiet", "add", kit, KIT]);
    git(&mac.main, &["commit", "-q", "-m", "kit"]);
    push(&mac);
    filter(&mac, "strip", "");
    let path = mac.worktree("one");
    git(&path, &["submodule", "--quiet", "update", "--init"]);
    assert!(found(&mac.report(), &path).is_empty());
    let kit = path.join(KIT);
    git(
        &kit,
        &["config", "filter.strip.clean", "grep -v secret; true"],
    );
    add(&kit, "a.ipynb", "code\nsecret output\n");
    is_clean(&path);
    assert_eq!(named(&mac, &path), serde_json::json!(["a.ipynb"]));
    let reason = serde_json::to_value(&judged(&mac.report(), &path).reasons[0]).unwrap();
    assert_eq!(reason["submodule"], KIT);

    // A submodule's large files are in the worktree's own git directory and go with it.
    add(&kit, "a.ipynb", "code\n");
    add_large_file(&mac, &kit, &pointer);
    let own = PathBuf::from(git(&kit, &["rev-parse", "--absolute-git-dir"]));
    let keep = |git_dir: &Path| {
        let folder = git_dir
            .join("lfs/objects")
            .join(&content[..2])
            .join(&content[2..4]);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(content), "a large picture\n").unwrap();
    };
    keep(&own);
    is_clean(&path);
    assert_eq!(named(&mac, &path), serde_json::json!(["a.png"]));
    keep(&mac.main.join(".git/modules").join(KIT));
    assert_eq!(found(&mac.report(), &path), [""; 0]);
}

#[test]
fn a_large_file_is_clear_while_the_repository_keeps_it() {
    let mac = mac();
    // What `git lfs clean` prints.
    filter(
        &mac,
        "lfs",
        "file=$(mktemp); cat > $file
grep -q ^version $file && exec cat $file; echo version https://git-lfs.github.com/spec/v1
echo oid sha256:$(/usr/bin/shasum -a 256 $file | cut -d' ' -f1); echo size $(($(wc -c < $file)))
rm $file\n",
    );
    commit(&mac.main, ".gitattributes", "*.png filter=lfs\n");
    commit(&mac.main, "a.png", "a large picture\n");
    push(&mac);
    let pointer = git(&mac.main, &["show", "HEAD:a.png"]);
    let content = pointer.lines().nth(1).unwrap().strip_prefix("oid sha256:");
    let content = content.unwrap();
    fs::write(mac.main.join("a.png"), "main has another\n").unwrap();
    let [left, kept, touched, edited] =
        ["left", "kept", "touched", "edited"].map(|name| mac.worktree(name));
    // Without the filter it is checked out as a pointer.
    assert_eq!(
        fs::read_to_string(left.join("a.png")).unwrap().trim(),
        pointer
    );
    for path in [&kept, &touched] {
        add(path, "a.png", "a large picture\n");
    }
    fs::write(edited.join("a.png"), "a LARGE picture\n").unwrap();
    for path in [&left, &kept, &touched] {
        is_clean(path);
    }
    // Now git has to read it again.
    let file = fs::File::options().write(true).open(touched.join("a.png"));
    file.unwrap().set_modified(UNIX_EPOCH + 2 * DAY).unwrap();

    let report = mac.report();
    assert!(found(&report, &left).is_empty());
    assert_eq!(
        found(&report, &kept),
        ["unrecorded_content"],
        "nowhere else"
    );
    let folders = format!(".git/lfs/objects/{}/{}", &content[..2], &content[2..4]);
    let folders = mac.main.join(folders);
    fs::create_dir_all(&folders).unwrap();
    fs::write(folders.join(content), "a large pict").unwrap();
    assert_eq!(
        found(&mac.report(), &kept),
        ["unrecorded_content"],
        "cut short"
    );
    fs::write(folders.join(content), "a LARGE picture\n").unwrap();
    assert_eq!(
        found(&mac.report(), &kept),
        ["unrecorded_content"],
        "damaged"
    );
    fs::write(folders.join(content), "a large picture\n").unwrap();
    let report = mac.report();
    for path in [&left, &kept, &touched] {
        assert_eq!(found(&report, path), [""; 0], "{}", path.display());
    }
    assert_eq!(found(&report, &edited), ["uncommitted_changes"]);
}

#[test]
fn what_git_only_converts_is_no_loss() {
    let mac = mac();
    fs::write(mac.main.join("id.txt"), "$Id$\n").unwrap();
    let wide: Vec<u8> = "wide\n".encode_utf16().flat_map(u16::to_le_bytes).collect();
    fs::write(mac.main.join("wide.txt"), wide).unwrap();
    // Recorded with these line ends before the attributes said that it is text.
    commit(&mac.main, "old.txt", "one\r\ntwo\r\n");
    let attributes = "id.txt ident\nwide.txt text working-tree-encoding=UTF-16LE\n\
                      old.txt text\nsrc/deep/lib.txt text eol=crlf\n";
    git(&mac.main, &["rm", "-q", "--cached", "wide.txt"]);
    fs::write(mac.main.join(".gitattributes"), attributes).unwrap();
    git(&mac.main, &["add", ".gitattributes", "wide.txt"]);
    git(&mac.main, &["commit", "-q", "-m", "attributes"]);
    push(&mac);
    let path = mac.worktree("one");
    let read = |file: &str| fs::read(path.join(file)).unwrap();
    assert!(read("id.txt").len() > 40, "with the object's name");
    assert_eq!(read("wide.txt").len(), 10);
    assert_eq!(read("src/deep/lib.txt"), b"one\r\n");
    assert_eq!(found(&mac.report(), &path), [""; 0]);
}

#[test]
fn a_file_that_is_no_text_but_was_recorded_as_one_is_only_whole_on_disk() {
    let mac = mac();
    // Of the last two encodings, git ignores the first and converts the second.
    let attributes = "*.bin text eol=lf\n*.txt text eol=lf\n*.a text=input\n*.b crlf\n\
                      *.c text working-tree-encoding=UTF-8\n\
                      *.d text working-tree-encoding=ISO-8859-1\n";
    commit(&mac.main, ".gitattributes", attributes);
    push(&mac);
    let [broken, whole] = ["broken", "whole"].map(|name| mac.worktree(name));
    // git takes the line ends' other byte out of all of these.
    let files = ["a.a", "a.b", "a.bin", "a.c", "a.d"];
    for file in files {
        add(&broken, file, "P\0\r\nx\r\n");
    }
    add(&whole, "b.txt", "one\r\ntwo\r\n");
    for file in files {
        add(&whole, file, "P\0\nx\n");
    }
    for path in [&broken, &whole] {
        git(path, &["commit", "-q", "-m", "files"]);
        git(path, &["push", "-q", "origin", "HEAD"]);
        is_clean(path);
    }
    assert_eq!(named(&mac, &broken), serde_json::json!(files));
    assert_eq!(found(&mac.report(), &whole), [""; 0]);
}

#[test]
fn reads_what_differs_and_says_nothing_of_what_is_gone() {
    let listed = b":100644 100644 aaa 000 M\0a\nb\0:100644 000000 bbb 000 D\0gone\0\
        :100644 120000 ccc 000 T\0link\0:100644 100755 ddd 000 M\0run\0";
    let read = entries(listed).unwrap();
    let read: Vec<_> = read
        .iter()
        .map(|e| (e.path.to_str().unwrap(), e.recorded.as_str(), e.alike))
        .collect();
    assert_eq!(
        read,
        [
            ("a\nb", "aaa", true),
            ("link", "ccc", false),
            ("run", "ddd", false)
        ]
    );
    assert!(entries(b"what\0a\0").is_none());
    assert_eq!(quoted(b"a\n\"\\b"), br#""a\n\"\\b""#);
}
