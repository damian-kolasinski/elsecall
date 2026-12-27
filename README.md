<img src="assets/icon/elsecall.png" width="72" height="72" alt="Elsecall app icon">

# Elsecall

**Run builds and tests across your Macs.** Elsecall queues heavy commands until your Mac has room. If you have an idle Mac mini, Elsecall can run the work there using your current Git changes. You and your coding agents can use the same commands.

The desktop app shows which Macs are online, how much CPU and memory they’re using, and what needs your attention. Start with one Mac and add others over Tailscale when you need them.

## Install

On an Apple silicon Mac with macOS 14 or later, run:

```sh
curl -fsSL https://github.com/damian-kolasinski/elsecall/releases/latest/download/install.sh | sh
```

The [installer](distribution/install.sh) uses mise to verify and install the signed release, starts the service for your account, and opens the desktop app. Open **Elsecall** from Spotlight later, or run `elsecall ui`. If your shell can’t find `elsecall`, use `~/.local/bin/elsecall`. The app offers **Upgrade and reopen** when an update is ready.

## Run your first build or test

Put `elsecall run --` in front of a command you already use. For example, in a project with a `make test` target:

```sh
elsecall run --label "acme test" -- make test
```

Elsecall waits for capacity, then starts the command and passes its output back to your terminal. Use `elsecall runs` to see what’s running or waiting. A stable label helps Elsecall learn how much capacity the command typically needs.

## Add a Mac and share the work

1. Sign in to Tailscale on your first Mac.
2. On the Mac you’re adding, turn on **System Settings → General → Sharing → Remote Login** and connect it to the same local network.
3. On your first Mac, open Elsecall, click **Add Mac**, and follow the setup prompts.

![Elsecall’s fleet window showing Mac availability, CPU and memory use, and a Mac waiting for Xcode](crates/elsecall-ui/tests/golden/members-light.png)

Wait for the new Mac to be ready. If it shows **Needs you**, open its **Setup** panel to finish setup. Then try this from a Git checkout on your first Mac. Elsecall picks where it expects the tests to finish soonest.

```sh
elsecall run --placeable --label "acme test" -- make test
```

If it picks another Mac, Elsecall copies your working tree, including uncommitted changes and untracked files that Git doesn’t ignore. Test output still appears in your terminal. You can [choose which generated files come back](docs/reference.md#workload-configuration), such as test reports.

## Use it with your coding agent

The installer sets up the Elsecall skill for Claude Code, Codex, and OpenCode installations it finds. If you install an agent later, run `elsecall skill setup` and start a fresh agent session. Open your project and ask:

> Integrate Elsecall into this project’s build and test commands. Read `elsecall skill show integrate`, keep the existing entry points, and verify a run.

## More help

- [Command reference](docs/reference.md#cli-contract) · <a name="admission-and-leases"></a>[Queueing and capacity](docs/reference.md#admission-and-leases)
- <a name="running-on-another-member"></a>[Remote runs](docs/reference.md#running-on-another-member) · <a name="workload-configuration"></a>[Workload configuration](docs/reference.md#workload-configuration)
- [Adding a Mac](docs/add-mac.md) · [Unlocking a member after a restart](docs/unlock-member.md) · [Configuration and secret file sync](docs/reference.md#configuration-sync)
- [Build from source](docs/reference.md#build-and-install) · [MIT License](LICENSE)
