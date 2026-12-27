//! The root shell `elsecall tools privileges` runs its scripts in: sudo, with an
//! administrator's password typed on the terminal or piped in.
use elsecall_contract::failure::Result;
use elsecall_macos::macos::sudo;

pub struct Sudo;

impl elsecall_tools::privileges_cli::RootShell for Sudo {
    fn run(&self, script: &str) -> Result<()> {
        let password = crate::piped_password::administrator(
            "sudo asks for an administrator's password to let this account place, select and license Xcode.",
        )?;
        sudo::run(script, password).map(drop)
    }
}
