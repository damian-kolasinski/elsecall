# Adding a Mac

How a Mac becomes a fleet member: the operator turns on Remote Login on it, then
the master does the rest over SSH. At the end the Mac is a member that the master
reaches and controls over the tailnet. It is **awaiting provisioning**, so placement
gives it no work. Installing its tools is
[fleet tool management](fleet-tools.md), a separate feature.

A change to anything here is a product decision and updates this document first.

## What the operator does

1. **On the new Mac, once:** System Settings → General → Sharing → Remote Login on,
   with "Allow access for" including the account used below (all users, the
   default, does). Join the master's Wi-Fi in System Settings › Wi-Fi, or connect
   both Macs to the same local network by Ethernet. The Add Mac sheet illustrates
   both Remote Login and Wi-Fi. When signing in to a recognized MacBook, lid-closed
   setup is selected by default. Connect power and leave the lid open until setup
   finishes. This disables system sleep, including on battery. Clear the checkbox
   if the MacBook should keep its usual sleep settings.
2. **On the master:** Add Mac in the fleet window, or `elsecall fleet nearby` in the
   CLI. The master lists the Macs it finds on the local network. A Mac it does not
   find can be added by host name or address.
3. **Pick the Mac and give an administrator account's name and password on it.**
   "Let Elsecall install Xcode on this Mac" is selected for a new Mac: Add Mac
   then uses the same password once more, at the end, to install Elsecall's
   Xcode helper and a sudoers rule for it alone (`--xcode-privileges` in the
   CLI). Clear it to keep the Mac without them; a person can run `elsecall
   tools privileges install` there later.
4. **Approve the Mac in Tailscale** when the Mac is not on the tailnet yet: the master
   opens Tailscale's login link in its browser, which is already signed in to the
   tailnet.
5. **Allow incoming connections on the new Mac** if macOS prompts for Elsecall or
   `tailscaled`. The Add Mac sheet shows what to click. If the automatic firewall
   change needs approval, Add Mac waits up to a minute for the rule to take effect.

The CLI form, for agents, is `elsecall fleet add <host> --user <account>` with the
password on standard input. It prints one JSON document like every other command.
While it waits for the Tailscale approval it prints the login link on standard
error and opens it in the browser; past its deadline it fails with
`tailscale_login_pending`, the link and the command that continues.

## What the master does

Every step checks before it changes anything, so running Add Mac again on a Mac
that stopped halfway continues where it stopped, and running it on a member repairs
it without changing its readiness.

1. **Finds Macs.** Bonjour browses `_ssh._tcp`, which a Mac with Remote Login on
   advertises, and `_companion-link._tcp`, which most Macs advertise while
   Continuity is on, and reads each host's model from `_device-info._tcp` to keep
   only Macs. A Mac seen only through `_companion-link._tcp` is listed with Remote
   Login off and what to turn on. Listing is best effort; a typed host name works
   without it. The Add Mac picker omits the current Mac, virtual Macs, and
   confirmed fleet members. Enter an address manually to add
   a virtual Mac or repair a fleet member.
   Discovery is a port; the production adapter uses the system's DNS-SD.
2. **Connects over SSH** to the Mac by its host name or address, with the account and
   password, and briefly retries if the Mac is unreachable. After seeing an SSH host
   key, the window requires that key before sending the password on a retry.
   The master checks the Mac before changing anything. It refuses a Mac it cannot run the master's build
   on (the build is arm64 for macOS 14 or later), an account that is not an
   administrator, and a password sudo does not accept. It reports the Mac's model,
   serial number and SSH host key fingerprint, which the operator may compare with
   About This Mac. It also refuses a firewall that blocks all incoming connections
   and a Mac that belongs to another fleet. Refusals that need only the fleet (not
   the master, a member unreachable or on another build) come before connecting.
3. **Puts the Mac on the tailnet.**
   - A Mac already on the master's tailnet is used as it is.
   - A Mac on another tailnet is refused, never switched, also when Tailscale there
     is logged out but remembers that tailnet.
   - Add Mac's own daemon that does not answer is installed again; another
     `tailscaled` that does not answer, such as Homebrew's, is refused with how to
     start it.
   - A Mac with the Tailscale app installed but not logged in is refused with what
     to open: the app's login needs a person on that Mac. Tailscale's variants
     cannot run side by side, so the master never installs a second one.
   - A Mac without Tailscale gets Tailscale's open-source `tailscaled` as a root
     LaunchDaemon (`tailscaled install-system-daemon`, with both commands in
     `/usr/local/bin`, where Elsecall looks for them). The binaries come from
     Homebrew's bottle for the newest macOS the Mac runs: each bottle's `tailscaled`
     needs its own macOS or later, and macOS 14 has none, so such a Mac is refused
     with a pointer to Tailscale's own download. The Tailscale version and each bottle's SHA-256
     are pinned in the Elsecall build, so the download is checked against what the
     build was reviewed with. Homebrew itself is not installed. This variant needs no
     system extension or VPN approval on the Mac. Features only the Tailscale app
     has, such as Taildrop, are not available on it.
   - launchd starts that daemon at boot and never again, so one that crashed or hung
     would keep the Mac off the tailnet, where nobody can reach it to restart it. Add
     Mac therefore installs a second root LaunchDaemon, `dev.elsecall.tailscale-guard`.
     Every two minutes it asks the daemon for its state and restarts it when two checks
     in a row got no answer, or found it unconnected while Tailscale's servers could be
     reached, then again every 16 minutes while that lasts. It leaves alone a daemon
     that waits for a person (a login, an approval, `tailscale down`) or for the
     internet, and one somebody unloaded. Running Add Mac again on a member adds the guard.
     It is for a `tailscaled` in `/usr/local/bin`, where Add Mac puts it; the Tailscale app
     and other daemons, such as Homebrew's, get none. To remove it on
     the Mac: `sudo launchctl bootout system/dev.elsecall.tailscale-guard` and
     `sudo rm /Library/LaunchDaemons/dev.elsecall.tailscale-guard.plist`.
   - `tailscale up` prints a login link; a daemon that never logged in takes the
     Mac's Bonjour name, one that did keeps its settings. The master opens the link
     and waits for the approval, then checks that the Mac's tailnet is the
     master's. A tailnet that approves devices gets its admin console opened
     instead. Only links on `login.tailscale.com` are opened.
4. **Prepares the Mac.** If the active developer tools lack Git, it installs the newest compatible Apple
   Command Line Tools package offered by Software Update and verifies Git.
   If Apple offers no package, the sheet gives the local install command.
5. **Installs Elsecall** by copying the master's own executable, so the new member
   runs the master's exact build, and running its `install --session background`.
   A member exists to take work with no one at the keyboard, so its service runs
   in the background session whoever is signed in at the time. A desktop-session
   service would stop when that person signs out, and stay down at the login
   window until someone signs in again, which also keeps upgrades from
   restarting it. A background-session service places no Elsecall app on the Mac
   (see sessions in [the reference](reference.md)); the fleet window belongs on the
   master.

   A Mac that is not a member yet but already runs the master's build in the
   desktop session, such as one where Add Mac stopped halfway, moves to the
   background session. A member in the desktop session, as Add Mac set members up
   before, is left running, since moving restarts its service and would end work
   other members placed on it: the step is skipped with the command to run there
   once it is idle (`elsecall install --session background`). A fleet upgrade
   moves such a member itself, after waiting for its work, once no one is signed
   in to it.

   It also installs a root LaunchDaemon, `dev.elsecall.boot.<account>`, so a
   background-session service comes back after the Mac restarts, before anyone
   logs in (after a FileVault unlock). launchd loads `~/Library/LaunchAgents`
   only into a desktop login, which skips an agent limited to the background
   session, and nothing loads that agent into the account's `user/<uid>` domain at
   boot: without the daemon the member stays unreachable after a restart until
   someone runs `elsecall service restart` there. The daemon runs once at boot as
   the account (`UserName`) and runs only
   `/bin/launchctl bootstrap user/<uid> ~/Library/LaunchAgents/dev.elsecall.agent.plist`.
   A desktop-session agent is refused there, so the daemon does nothing for one,
   and after an uninstall it finds no agent. Running Add Mac again on a member
   installs it with the current build. `elsecall service start-at-boot` on the Mac
   can install the starter directly. To remove the starter, run
   `sudo launchctl bootout system/dev.elsecall.boot.<account>` and
   `sudo rm /Library/LaunchDaemons/dev.elsecall.boot.<account>.plist` on that Mac.
   With the starter, a desktop Mac's power settings are changed so that it stays a
   member with no one at it: it no longer sleeps when idle and starts again after a
   power cut (`pmset -c sleep 0 autorestart 1`, only those not set so already). A
   laptop, a Mac with a battery, keeps its own. A Mac that does not take the
   settings still joins, and the fleet lists them as needing attention;
   `elsecall service unattended` on the Mac makes the same changes later.
6. **Opens the Application Firewall** for Elsecall, and for Add Mac's `tailscaled` so
   peers connect directly rather than through Tailscale's relays, when it is on,
   with sudo. This changes the rule that Elsecall only reports firewall rules
   ([fleet membership](fleet-membership.md)): during Add Mac the operator has
   granted administrator access for exactly this.

   If the firewall still blocks a program, Add Mac tells the operator to click
   **Allow** on the new Mac. It tries the new Mac's Elsecall listener over the
   tailnet so macOS can bring up the prompt, and checks for the rule while it
   waits. If the prompt is absent, use System Settings › Network › Firewall ›
   Options. A managed firewall profile can preapprove the app for unattended setup.

   It also installs a root LaunchDaemon, `dev.elsecall.firewall-guard`, whether the
   firewall is on or off. The firewall can ask whoever sits at the Mac's console
   "Accept incoming network connections?" even for a program an administrator
   allowed, and a console user who leaves that unanswered and logs out denies it: the
   rule turns to Block, every member's connection is accepted and closed unanswered,
   and only an administrator can lift it. Every 30 seconds the guard allows again any
   of those programs whose rule blocks. It cannot see a prompt that is still waiting
   for an answer, while connections wait too, and it adds no rule the firewall does
   not have. Running Add Mac again on a member installs or updates the guard. To
   remove it on the Mac:
   `sudo launchctl bootout system/dev.elsecall.firewall-guard` and
   `sudo rm /Library/LaunchDaemons/dev.elsecall.firewall-guard.plist`.
7. **Authorizes the master's SSH key.** The operator's public key on the master
   (`~/.ssh/id_ed25519.pub`, or the first of the other default keys) is added to the
   account's `authorized_keys`, limited to connections from the tailnet ranges and
   marked as Elsecall's. The master can then reach the Mac over the tailnet when
   Elsecall itself is broken. `fleet leave` and `uninstall` on the Mac remove the
   marked lines. A master without a key is told how to create one; the step is
   skipped, not failed. Remote Login stays on, including password logins on the
   local network, as the operator turned it on.
8. **Enrolls the Mac** with the code its `fleet identity` prints, marked awaiting
   provisioning, then has it `fleet join`.
9. **Verifies** that the Mac answers over the tailnet as a member, in sync with the
   master's roster, and reports when its Tailscale node key expires.
10. **Syncs configuration** to the new member. If managed service settings require
    a restart, Add Mac waits for them to be applied. If lid-closed setup was
    selected, Add Mac checks AC power before installation and changes the sleep
    settings after the other setup steps succeed. The member remains awaiting
    provisioning for its project tools and automatic job placement.
11. **Lets Elsecall install Xcode**, when selected: renders, with the master's
    own build, the root script `elsecall tools privileges install` runs (the
    helper for this account and a sudoers rule for it alone), runs it as root
    through sudo like Add Mac's other root steps, then checks that the installed
    Elsecall's `elsecall tools privileges` reports them ready
    ([fleet provisioning](fleet-provisioning.md), "Xcode's root steps"). The
    password goes to sudo only, never to Elsecall on the Mac. This is the person
    step that would otherwise wait for someone at the new Mac: the master's
    provisioning loop copies Xcode there later without a password. It comes
    last, after the Mac joined and after lid-closed setup, so a failure here
    reports `member_xcode_privileges_failed` with sudo's own words in its
    details: the Mac is a member, and the step can be repeated by running Add
    Mac again or `elsecall tools privileges install` on the Mac. The option is
    selected for a new Mac and cleared when Add Mac repairs a member, so a
    member whose privileges a person removed does not get them back unasked.

## Decisions

- **Root runs only system programs it fetched itself.** Root steps run under
  `/usr/bin/sudo` with an empty environment and only system directories on `PATH`,
  and every account command gets the same `PATH`, since the account's shell setup
  could put its own `mkdir` or `shasum` first. Tailscale is downloaded, checked
  and installed by root in a directory root created, never from a path the
  account could change.
- **The boot starter runs as the account, not as root.** A background-session
  service has to start at boot without a login and still run as the account, in
  the account's own launchd domain, where the commands it runs for other members
  reach the account's per-user services. Making the service itself a system
  LaunchDaemon with `UserName` would start it at boot, but it would run in the
  system domain, and every install, update and restart would need root, which a
  fleet upgrade does not have. So the service stays the LaunchAgent it was, and
  the one root step is a daemon root only loads: launchd drops to the account
  before it runs `/bin/launchctl`, which bootstraps the account's own agent into
  the account's own domain, as the account could itself. Verified in a macOS VM
  restarted with no one logged in: a background installation without the starter
  stayed down, and with it the service answered 14 seconds after boot, launchd
  recording the starter's bootstrap as successful. A desktop-session agent was
  refused by that domain, and after an uninstall the starter found no agent;
  neither started anything.
- **The Tailscale guard starts nothing an account could replace.** Where Homebrew owns
  `/usr/local/bin`, an account can replace what is in it. So the guard asks
  `tailscaled` for its state with `curl` over the daemon's own socket, not with
  `/usr/local/bin/tailscale`, and has launchd restart the daemon only while root owns
  the file, `/usr/local/bin` and `/usr/local` and nobody else can write to them.
  Otherwise the add's report says so (`tailscale_restarts: false`), and the guard writes
  it to the system log and leaves the restart to a person. launchd
  itself starts the daemon from there at boot, whoever owns it, as Tailscale set up. On a
  member that Add Mac gave its daemon, launchd's record of the job showed no
  keep-alive, only `runatload`, and the socket answered with the state the guard
  reads. Like the firewall guard, it never reboots the Mac.
- **A root guard acts on the account's executable, as data only.** The firewall
  guard keeps running as root, and it acts on a path the
  account can change. It runs only `socketfilterfw` and `logger`, by absolute path
  and in launchd's empty environment, with the program paths as arguments, and never
  runs the programs. A firewall rule already follows the program's path from build to
  build, so allowing it again grants nothing the account could not get by replacing
  the file. It skips anything but a regular file reached without a symbolic link, and
  acts only on the path's own rule when that rule blocks; `socketfilterfw` changes no
  file, and a path without a rule reads as permitted, so it is left alone. The
  firewall records a rule with the code signature of the file at the path, so an
  account that puts another program's bytes there, and gets its rule to Block, has
  the guard allow that signature for the path; that program's own rules elsewhere
  stay as they were. Nothing runs as root but `socketfilterfw`. Verified in a macOS
  VM: a rule that a denied prompt turned to Block, and one set to Block by hand, were
  allowed again on the guard's next run, a linked path was left alone, and an
  unsigned file was unchanged by `--add`.
- **SSH from the master, not an installer on the Mac.** A plain Mac exposes nothing
  else the master can use, and an installer delivered to it would need a Developer ID
  signature, notarization and several approvals on the Mac. Turning on Remote Login
  is one switch and is part of macOS.
- **The add runs in the process the operator started.** macOS Local Network privacy
  denies a LaunchAgent, such as the Elsecall service, connections to local network
  addresses: a probe run under launchd got "No route to host" from a Mac that the
  same probe reached from a shell. A command run from Terminal or over SSH is
  allowed, and an app asks once. So discovery and the SSH session run in the CLI
  process (`elsecall fleet nearby`, `elsecall fleet add`), and the window runs that
  CLI as its child, so the permission is asked for as Elsecall's. The CLI uses the
  local service only for what it already does: the master's identity and enrolling.
- **The password stays in memory.** The window keeps it for retries of the same
  add and wipes it when the add succeeds, sign-in is rejected, or the operator
  goes back, stops the add or closes the sheet. The CLI receives it on standard input. OpenSSH
  gets it through an askpass helper from a private socket, and sudo receives it on
  standard input. Later work, such as provisioning, uses its own authorization.
- **The SSH host key is trusted on first use on the local network.** The operator
  picked the Mac by name from the local network, and its host key must not change
  for the rest of the command or while retrying in the same sheet. SSH ignores the
  operator's configuration, agent and keys. A device on the same network that answers in its
  place learns the password, and the master would install Elsecall on it and enroll
  it. An enrolled member can change the roster and move the master role, so this is
  more than a leaked password. Comparing fingerprints by hand would break the
  one-switch flow, so the risk is accepted; the operator may compare the reported
  model, serial number and fingerprint. Holding back synced files from a new member
  would not contain it, since an enrolled member can mark itself ready.
- **Awaiting provisioning is roster state.** A member enrolled by Add Mac is listed
  in the roster's `awaiting_provisioning`, so every member and every future master
  agrees on it. Placement leaves it out and says why in the run's reason; work that
  names it with `--member` still runs there, which is how the master controls it.
  Configuration sync and upgrades include it as any member. It cannot become master.
  The master's provisioning loop marks it ready once everything the fleet's
  pins ask of it is installed ([fleet provisioning](fleet-provisioning.md),
  "Delivery 6"), and `elsecall fleet ready <name>` still does by hand, each
  with a roster change, which, like every
  roster change, is refused while a member is unreachable unless forced. A roster
  with no member awaiting provisioning serializes exactly as before. A member on a
  build that predates this drops the list when it stores the roster, and a roster
  change it makes marks every waiting member ready. So Add Mac refuses while a
  reachable member runs another build than the master, with `fleet upgrade` as the
  fix.
- **Only the master adds Macs.** This is a product choice, not a security boundary:
  any member can still enroll by hand. The master's build is the one copied, and the
  master is where the fleet is looked after.
- **A member left in a desktop session needs a login after a reboot.** `tailscaled`
  runs at boot, but a desktop-session service starts only at the account's login.
  Add Mac installs members in the background session, which its boot starter
  starts at boot; only members added before that, and not yet moved, still run in
  the desktop session.
- **Tailscale node keys expire.** A node approved through a login link expires after
  the tailnet's key expiry, 180 days by default, and then drops off the tailnet.
  Disabling expiry needs the Tailscale admin console, so Add Mac reports the expiry
  and links to the console instead of changing it.

## Slices

1. This document; the earlier AirDrop installer and invitation work is removed.
2. Members awaiting provisioning take no placed work; `fleet ready` marks one
   ready.
3. `elsecall fleet nearby`: Macs on the local network.
4. `elsecall fleet add` over SSH for a Mac already on the master's tailnet.
5. Tailscale for a Mac that is not on the tailnet.
6. Add Mac in the fleet window.

End-to-end evidence uses a Tart VM ([e2e-vm.md](e2e-vm.md)) as the new Mac. Its
image already has Remote Login on and Homebrew installed; neither changes the flow,
which needs Remote Login and does not use Homebrew. Enter the VM's address
manually in the picker.
