//! This Mac's SSH host keys: the public halves, which anyone may read.
//!
//! macOS keeps a copy of the same keys on the volume it starts from, so its SSH
//! server shows them before the data volume is unlocked too.
use std::path::Path;

const DIRECTORY: &str = "/etc/ssh";
const KEYS: [&str; 3] = [
    "ssh_host_ed25519_key.pub",
    "ssh_host_ecdsa_key.pub",
    "ssh_host_rsa_key.pub",
];

/// Empty when Remote Login was never turned on.
pub(crate) fn ssh_host_keys() -> Vec<String> {
    keys_in(Path::new(DIRECTORY))
}

fn keys_in(directory: &Path) -> Vec<String> {
    KEYS.iter()
        .filter_map(|name| {
            let line = std::fs::read_to_string(directory.join(name)).ok()?;
            // The third field is a comment that names an account and a host.
            let mut fields = line.split_whitespace();
            Some(format!("{} {}", fields.next()?, fields.next()?))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_read_without_their_comments() {
        let directory = tempfile::tempdir().unwrap();
        assert!(keys_in(directory.path()).is_empty());
        let write = |name: &str, text: &str| {
            std::fs::write(directory.path().join(name), text).unwrap();
        };
        write("ssh_host_rsa_key.pub", "ssh-rsa BBBB\n");
        write(
            "ssh_host_ed25519_key.pub",
            "ssh-ed25519 AAAA root@mac-mini\n",
        );
        write("ssh_host_ecdsa_key.pub", "");
        assert_eq!(
            keys_in(directory.path()),
            ["ssh-ed25519 AAAA", "ssh-rsa BBBB"]
        );
    }
}
