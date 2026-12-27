//! The Mac being added, as the master reaches it: what it is, its tailnet, and the
//! changes Add Mac makes there. The production adapter is SSH (`openssh_mac`).
use crate::inbound_firewall::Rule;
use elsecall_contract::failure::Result;
use elsecall_peers::tailscale_bottle::Bottle;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// What the Mac is, read once before anything changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MacFacts {
    pub macos_version: String,
    /// `arm64` or `x86_64`, as `uname -m` reports it.
    pub architecture: String,
    pub model: Option<String>,
    pub serial_number: Option<String>,
    pub account: String,
    #[serde(skip)]
    pub uid: u32,
    #[serde(skip)]
    pub home: String,
    pub administrator: bool,
    /// The Mac's Bonjour name, which becomes its tailnet name when Add Mac
    /// puts it on the tailnet.
    pub local_host_name: Option<String>,
}

impl MacFacts {
    /// The macOS major version, such as 26.
    pub fn macos_major(&self) -> Option<u32> {
        self.macos_version.split('.').next()?.parse().ok()
    }
}

/// Which Tailscale the Mac has, and whether it is on a tailnet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteTailnet {
    /// No Tailscale is installed.
    Absent,
    /// Installed, but its daemon does not answer.
    NotRunning { variant: TailscaleVariant },
    /// Its daemon answers but the Mac is not on a tailnet: logged out, waiting
    /// for a login, or waiting for the tailnet's device approval. `domain` is the
    /// tailnet it belongs or belonged to, when it knows one.
    LoggedOut {
        variant: TailscaleVariant,
        domain: Option<String>,
    },
    /// On a tailnet, through `variant`'s daemon.
    Online {
        variant: TailscaleVariant,
        node: TailnetNode,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TailscaleVariant {
    /// The Tailscale app, from the App Store or Tailscale's own download.
    App,
    /// The open-source `tailscaled` that Add Mac installs in `/usr/local/bin`.
    AddMacDaemon,
    /// Another open-source `tailscaled`, such as Homebrew's.
    OtherDaemon,
}

/// Tailscale's own login or admin link. The master opens it in a browser, so it
/// can only be made from a link on `login.tailscale.com`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct LoginLink(String);

impl TryFrom<String> for LoginLink {
    type Error = String;
    fn try_from(url: String) -> std::result::Result<Self, String> {
        Self::parse(&url).ok_or_else(|| "not a Tailscale login link".into())
    }
}

impl LoginLink {
    pub fn parse(url: &str) -> Option<Self> {
        (url.starts_with("https://login.tailscale.com/")
            && url.len() <= 2048
            && url.bytes().all(|b| b.is_ascii_graphic()))
        .then(|| Self(url.to_owned()))
    }
    /// Where the tailnet's admin approves new devices.
    pub fn device_approval() -> Self {
        Self("https://login.tailscale.com/admin/machines".into())
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<LoginLink> for String {
    fn from(link: LoginLink) -> String {
        link.0
    }
}

/// Where logging the daemon in stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Login {
    /// It is on a tailnet.
    Online,
    /// The operator approves it at this link.
    Approve(LoginLink),
    /// It logged in; the tailnet's admin must still approve the device.
    DeviceApproval,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailnetNode {
    /// The node's name on the tailnet, which becomes its member name.
    pub name: String,
    /// The tailnet's DNS domain, such as `example.ts.net`.
    pub domain: Option<String>,
    pub addresses: Vec<std::net::IpAddr>,
    /// When the node's key expires, as Tailscale reports it (RFC 3339); `None`
    /// when expiry is disabled.
    pub key_expiry: Option<String>,
}

/// The master's Elsecall build: its executable and, when the release has one, the
/// fleet window beside it.
#[derive(Debug, Clone)]
pub struct Build {
    pub executable: PathBuf,
    pub window: Option<PathBuf>,
}

/// What installing the guard of Add Mac's `tailscaled` found and did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TailscaleGuard {
    /// It was not there yet, or was another build's.
    pub changed: bool,
    /// Only root can change the daemon's executable, so the guard may start it.
    pub can_restart: bool,
}

/// The Mac being added. Every change is idempotent: it checks before it acts.
///
/// Used through generics within one task, never as a trait object.
#[allow(async_fn_in_trait)]
pub trait RemoteMac {
    /// The fingerprint of the SSH host key this session trusts.
    fn host_key(&self) -> &str;
    async fn facts(&mut self) -> Result<MacFacts>;
    /// Whether sudo accepts the account's password.
    async fn sudo_accepted(&mut self) -> Result<bool>;
    async fn tailnet(&mut self) -> Result<RemoteTailnet>;
    /// Installs `bottle`'s `tailscaled` as a root LaunchDaemon, then `tailscale`,
    /// both in `/usr/local/bin`. For a Mac without Tailscale, or to repair Add
    /// Mac's own daemon when it does not answer.
    async fn install_tailscale(&mut self, bottle: &Bottle) -> Result<()>;
    /// Starts logging the daemon in, as `hostname` when given (only for a daemon
    /// that never logged in), and says where the login stands.
    async fn start_tailscale_login(&mut self, hostname: Option<&str>) -> Result<Login>;
    /// The installed Elsecall's build ID, or `None` when it is not installed or
    /// not running.
    async fn installed_build(&mut self) -> Result<Option<String>>;
    /// Checks that a MacBook selected for lid-closed operation is on AC power.
    async fn check_lid_closed_power(&mut self) -> Result<()>;
    /// Configures a MacBook to stay awake with its lid closed.
    async fn keep_awake_with_lid_closed(&mut self) -> Result<()>;
    /// Runs `script`, the root script the master's build renders for the
    /// account's Xcode helper and its sudoers rule, as root, then checks that
    /// the installed Elsecall reports them ready.
    async fn install_xcode_privileges(&mut self, script: &str) -> Result<()>;
    /// Ensures the active developer tools supply Git, reporting whether they were installed.
    async fn ensure_command_line_tools(&mut self) -> Result<bool>;
    /// Copies `build` to the Mac and runs its `install` for the background
    /// session, returning its data.
    async fn install(&mut self, build: &Build) -> Result<serde_json::Value>;
    /// Runs the installed `elsecall` with `args`, returning its data, or its
    /// error as a failure.
    async fn elsecall(&mut self, args: &[&str]) -> Result<serde_json::Value>;
    /// What the Application Firewall does with incoming connections to `program`.
    async fn incoming(&mut self, program: &str) -> Result<Rule>;
    /// Tries to allow incoming connections to `programs`. Read the rules afterward
    /// to check whether the firewall applied the changes.
    async fn allow_incoming(&mut self, programs: &[String]) -> Result<()>;
    /// Keeps the Application Firewall passing incoming connections to `programs`
    /// from now on, whoever denies them later; true when that changed anything.
    async fn guard_incoming(&mut self, programs: &[String]) -> Result<bool>;
    /// Restarts the `tailscaled` that Add Mac installed whenever it stops working,
    /// from now on.
    async fn guard_tailscale(&mut self) -> Result<TailscaleGuard>;
    /// Has the Mac start the account's background-session service at boot from
    /// now on, before anyone logs in, by bootstrapping the installation's
    /// LaunchAgent at `agent`; true when that changed anything.
    async fn start_at_boot(&mut self, account: &str, uid: u32, agent: &Path) -> Result<bool>;
    /// Has a desktop Mac stay awake when idle and start again after a power cut
    /// from now on, leaving a laptop as it is; true when that changed anything.
    async fn stay_available(&mut self) -> Result<bool>;
    /// Adds `line` to the account's `authorized_keys` unless its key is there;
    /// true when it was added.
    async fn authorize_key(&mut self, line: &str) -> Result<bool>;
}
