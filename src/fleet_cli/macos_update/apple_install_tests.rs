//! Exercise the actual member script with stand-ins for launchd, power, sudo
//! and Software Update. It must not depend on a real password or reboot a Mac.
use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    process::{Command, Stdio},
};

#[test]
fn apple_receives_only_the_selected_label_and_owner_password_over_stdin() {
    let dir = tempfile::tempdir().unwrap();
    let helper = |name: &str, body: &str| {
        let path = dir.path().join(name);
        fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    };
    let ec = helper(
        "elsecall",
        r#"
case "$1" in
    runs) echo '{"data":{"member":{"capacity":{"capacity":2},"in_use":2}}}' ;;
    fleet) echo '{"data":{"epoch":3,"master":"mac-mini","members":[{"this_member":true,"key":"key","in_sync":true,"readiness":"ready"}]}}' ;;
    *) exit 1 ;;
esac"#,
    );
    let agent = dir.path().join("Library/Application Support/Elsecall");
    fs::create_dir_all(&agent).unwrap();
    std::os::unix::fs::symlink(ec, agent.join("elsecall")).unwrap();
    let power = helper(
        "pmset",
        r#"printf "Now drawing from '%s Power'\n" "$POWER""#,
    );
    let sudo = helper(
        "sudo",
        r#"
test -z "${password+x}" || exit 1
if [ "$1" = -S ]; then IFS= read -r candidate && test "$candidate" = fixture-only; exit; fi
test "$1" = -n && test "$2" = -- || exit 1
shift 2
exec "$@""#,
    );
    let apple = helper(
        "softwareupdate",
        r#"
test "$#" = 7 && test "$1" = --install && test "$2" = "macOS 27.2.1-26B131" &&
test "$3" = --restart && test "$4" = --user && test "$5" = "$(/usr/bin/id -un)" &&
test "$6" = --stdinpass && test "$7" = --agree-to-license || exit 1
IFS= read -r candidate
test "$candidate" = fixture-only && test -z "${password+x}" && touch "$HOME/submitted""#,
    );
    let launchctl = helper(
        "launchctl",
        r#"
if [ "$1" = print ]; then exit 0; fi
test "$1" = asuser && test "$2" = "$(/usr/bin/id -u)" || exit 1
shift 2
exec "$@""#,
    );
    let script = include_str!("apple_install.sh")
        .replace("/usr/bin/pmset", power.to_str().unwrap())
        .replace("/usr/bin/sudo", sudo.to_str().unwrap())
        .replace("/usr/sbin/softwareupdate", apple.to_str().unwrap())
        .replace("/bin/launchctl", launchctl.to_str().unwrap())
        .replace("/usr/bin/curl", "/usr/bin/true")
        .replace("/bin/sleep", "/usr/bin/true");
    for (power, exit) in [("Battery", 71), ("AC", 0)] {
        let mut child = Command::new("/bin/sh")
            .args([
                "-c",
                &script,
                "update",
                "macbook-pro",
                "macOS 27.2.1-26B131",
                "2",
                "3",
                "mac-mini",
                "key",
            ])
            .env("HOME", dir.path())
            .env("password", "previously exported")
            .env("ELSECALL_MEMBER", "macbook-pro")
            .env("ELSECALL_ADMISSION", "granted")
            .env("ELSECALL_RUN_ID", "fixture")
            .env("POWER", power)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"fixture-only\n")
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(exit));
        assert!(out.stdout.is_empty() && out.stderr.is_empty());
        assert_eq!(dir.path().join("submitted").exists(), exit == 0);
    }
}
