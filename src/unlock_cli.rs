//! `elsecall fleet unlock`: unlocks a member that restarted with FileVault on. It
//! runs in the CLI's own process, which macOS lets reach the local network, unlike
//! the service.
use elsecall_contract::failure::{Failure, Result};
use elsecall_fleet::unlock::{self, Answer, Event, Request};
use elsecall_host::paths::Paths;
use elsecall_macos::openssh_mac::unlock::OpensshLockedMac;
use serde_json::Value;
use std::io::{IsTerminal, Write};

pub(crate) async fn run(paths: &Paths, request: Request) -> Result<Value> {
    let stdin = std::io::stdin();
    let terminal = stdin.is_terminal();
    let password = crate::piped_password::read(&mut stdin.lock(), terminal)?;
    let askpass = std::env::current_exe()
        .map_err(|error| Failure::io("Find this executable for SSH", error))?;
    let mut mac = OpensshLockedMac::new(password, askpass);
    let member = request.member.clone();
    let progress = |event| {
        let what = match event {
            Event::Trying { host } => format!("trying {host}"),
            Event::Answered { answer } => match answer {
                Answer::Unlocked => "unlocked; waiting for it to start",
                Answer::HungUp => "it hung up after the password; waiting for it to start",
                Answer::NotLocked => "it is not locked; waiting for it to answer as a member",
                Answer::Refused { .. } | Answer::TooManyWrong => "it refused the password",
            }
            .to_owned(),
        };
        let _ = writeln!(std::io::stderr(), "elsecall fleet unlock {member}: {what}");
    };
    let report = unlock::unlock(&mut mac, &paths.socket(), &request, progress).await?;
    Ok(serde_json::to_value(report).expect("serializable report"))
}
