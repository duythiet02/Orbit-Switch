<div align="center">
  <img src="docs/images/logo.png" width="96" height="96" alt="Orbit Switch logo">
  <h1>Orbit Switch</h1>
  <p>Switch accounts, check quotas, and route API requests across six AI coding tools on Windows.</p>
  <p>
    <a href="https://github.com/duythiet02/Orbit-Switch/releases"><img src="https://raw.githubusercontent.com/duythiet02/Orbit-Switch/badges/downloads.svg" height="32" alt="Orbit.exe downloads"></a>
    <a href="https://github.com/duythiet02/Orbit-Switch/stargazers"><img src="https://raw.githubusercontent.com/duythiet02/Orbit-Switch/badges/stars.svg" height="32" alt="GitHub stars"></a>
    <a href="https://github.com/duythiet02/Orbit-Switch/forks"><img src="https://raw.githubusercontent.com/duythiet02/Orbit-Switch/badges/forks.svg" height="32" alt="GitHub forks"></a>
  </p>
  <p><a href="https://github.com/duythiet02/Orbit-Switch/releases/download/v0.6.17/Orbit.exe"><img src="docs/images/download.svg" width="276" alt="Download Orbit.exe for Windows x64"></a></p>
  <p><a href="https://github.com/duythiet02/Orbit-Switch/releases/tag/v0.6.17">v0.6.17 release notes</a> · Windows 10/11 x64 · English &amp; Vietnamese · <a href="LICENSE">GPL-3.0</a></p>
  <p><a href="https://duythiet02.github.io/Orbit-Switch/">Website</a> · <a href="docs/images/tour.gif">Screenshot tour</a></p>
</div>

![Orbit Switch showing the active Antigravity account, remaining quota, and connection options](docs/images/accounts.png)

*Captured in Orbit Switch v0.6.1 using an isolated test profile. The account and usage figures are sample data.*

## Get started

1. [Download Orbit.exe](https://github.com/duythiet02/Orbit-Switch/releases/download/v0.6.17/Orbit.exe) and run it on Windows with the Microsoft Edge WebView2 Runtime installed. No Orbit installer is required.
2. Select an app in the sidebar. Use **Accounts** to manage sign-ins or **Add API** to configure a provider.
3. Choose a compatible connection and select **Apply**. For automatic failover, start **Local Router** and add a fallback step.

Orbit opens in English by default. Choose Vietnamese under **Settings & backup** to switch languages. Orbit remembers your choice.

### New in v0.6.17 · Antigravity welcome and task continuation

Orbit can bring the verified Antigravity window to the front, select Continue on the recognized welcome screen with your opt-in, and wait for the original conversation before requesting continuation. If the window or task cannot be verified, Orbit stops safely.

The previous release added **Switch Codex to ChatGPT**.

When Codex uses a custom API or Orbit Local Router, the Accounts panel shows **Using API**. To return to ChatGPT, select **Switch to ChatGPT**, review the configuration change and select **Confirm changes**. To use a specific saved account, select **Switch** on its card.

Orbit pauses automatic account switching while Codex uses an API or Orbit cannot read the configuration. [How Codex connections and saved sessions work](docs/ACCOUNT-TOOLS.md#codex-api-and-chatgpt)

### Recover an Antigravity Desktop task after a quota limit

When Antigravity reports that a task stopped because its quota ran out, Orbit can switch to a saved account and ask Desktop to continue **in the original conversation**. Desktop stays open. Orbit checks the task, account and remaining quota, then requests continuation once to prevent a loop.

1. Save at least two Google sessions in the same group. Only group accounts authorized to share the task context. Ungrouped accounts share a group.
2. In **Antigravity**, enable **Auto-switch accounts**. Open **Account tools** with **Ctrl + Shift + K** and enable **Allow CLI switching while Antigravity is open with no running or pending tasks**.
3. Select **Resume the same task in Antigravity Desktop when quota runs out**. Keep Orbit running. This adds a [Google Stop hook](https://antigravity.google/docs/hooks/#stop) to `~/.gemini/config/hooks.json`. Turn the option off before moving Orbit.exe.

**Optional welcome screen handling.** Orbit can select **Continue** on the recognized English welcome screen for accounts saved when you opt in. Both boxes must already be checked. This allows Google to use interaction data and send email updates. [Review the settings and safeguards](docs/ACCOUNT-TOOLS.md#antigravity-desktop-task-recovery)

Recovery needs a new quota error from Desktop and a backup with quota left in every matching window. It can use a backup below the normal switching threshold if necessary. If Desktop keeps the previous sign-in or does not send the event, check the account and task manually. Full recovery after live quota exhaustion across two accounts has not been verified.

### Add Codex accounts without switching

In **Codex**, choose **Add from Chrome → Sign in now**. With the default OpenAI connection, your first sign-in becomes active. Once you have an active session, Orbit saves each additional account or workspace as an encrypted backup. Using **Sign in again** on a backup also keeps your current session in place.

- **Switch manually** with **Switch** on the account you want to use.
- **Switch automatically** by enabling **Auto-switch accounts & continue agent**. After a confirmed quota failure, Orbit skips blocked accounts and accounts with an exhausted quota window. It picks the eligible backup with the earliest upcoming reset. Unknown reset times come last. Ties follow saved order, regardless of plan or remaining percentage.

For example, if two eligible backups have 15% and 80% left and reset at 2 PM and 5 PM today, Orbit picks the 2 PM account.

### Saved Codex sessions

- **Keep saved sessions current.** While Orbit runs, it checks the default Codex session file every 15 seconds. When Codex renews a session, Orbit updates the encrypted copy for the matching account and workspace, even with the Accounts panel closed.
- **Protect newer sign-ins.** Opening the account list or selecting the active account no longer replaces a newer session just because an older one expires later. Incomplete updates leave the saved session intact.
- **Avoid competing renewals.** Quota checks and Local Router coordinate refreshes. Orbit lets a running Codex client manage its active session and checks a backup that is close to expiry before switching.

Signing out of Codex leaves the saved card in Orbit. Orbit does not sign you back in automatically. If OpenAI rejects a renewal, sign in again for that account. [How saved sessions work](docs/ACCOUNT-TOOLS.md#codex-sessions)

### Codex Desktop recovery

- **Desktop detection.** Orbit recognizes configuration flags before the app-server command and checks the execution helper against its parent process, executable and Windows session.
- **Wait for other work.** Continuous monitoring keeps the failed turn pending while another task, queued message or independent CLI is active. Orbit shows the reason and checks the same turn again before starting the countdown.
- **Continue the original conversation.** Enable **Auto-switch accounts & continue agent** in Codex accounts. When a supported local turn fails with a confirmed usage limit, Orbit checks the backup quota, requests a normal Desktop exit, then reopens the same thread. Orbit submits one continuation only after verifying the new writer. A refused exit stops the switch.

The recovery test uses the real Codex app-server with simulated limits in a separate profile. Live quota exhaustion across two signed-in Desktop accounts has not been verified. A continuation starts a new turn in the original conversation. Review unfinished external actions before repeating them.

### Account recovery and safer switching

- **Session protection.** Codex checks workspace identity before replacing a saved session. Orbit retries pending credential updates when the account list refreshes. Google sign-in confirms the new snapshot before reporting it as saved.
- **Local Router OAuth Account Pool.** Opt in to **Codex OAuth Pool** or **Gemini CLI OAuth Pool** (or add `oauth:codex` / `oauth:gemini_cli` / individual saved accounts to Combo steps). Requests routed through Local Router use single-flight token refresh, quota reserve filtering, structured 429 vs. rate-limit classification with server reset timestamps, **Cache-first** grace retries, **By API key** / **By session** affinity, adaptive-TTFT **Stream Peek** before committing SSE headers, streaming token usage tracking, and `/backend-api/codex/responses` + `/v1/responses/compact` + `/orbit/status` endpoints.
- **Codex Smart Auto Resume (Auto Pool &amp; global countdown).** Watch a single thread or enable continuous **Auto Pool** monitoring across actively held local Codex Desktop threads. Per-task recovery chains persist across restarts to avoid account ping-pong and reset automatically when the user starts a new turn. A global countdown banner (also reachable when a modal is open) offers **Switch now**, **Wait until idle**, and **Cancel** before closing Codex Desktop, backed by atomic multi-process receipts (`persist_noclobber`), crash recovery for stale pre-close claims, and synchronous durable cancellation records.
- **Cancel OAuth sign-in** adds a **Cancel** / **Cancel sign-in** button while waiting for Chrome confirmation, aborting the helper and preserving the previous saved session.

Continuing a conversation with a backup account shares its context with that account. Choose accounts authorized for the work. Orbit cannot transfer an unproxied live task between accounts unless the app supports restarting or continuing the session. Remote jobs, WSL, custom launchers, and Codex Desktop real-world continuation remain subject to each app's runtime constraints.

### Account management

- **Dashboard.** Search accounts across all six tools and check supported quotas without switching sessions. Inactive Antigravity accounts show their last recorded readings. Press **Ctrl + Shift + H** in Orbit to hide account identities.
- **Faster sign-in.** Open the selected Chrome profile with **Web sign-in only** to leave the CLI session unchanged. For Codex, you can download and verify the CLI before starting a CLI sign-in.
- **Account tools.** Press **Ctrl + Shift + K** for groups, forecasts and optional Windows alerts. Background switching requires a quota threshold, background refresh and a separate opt-in. By default, Orbit waits until Antigravity and its CLI have closed.
- **Recovery.** Restore removed cards from each platform’s seven-day recycle bin without activating them. Orbit also keeps an encrypted recovery index for Google accounts.
- **Routing and projects.** Choose ordered fallback, round robin, session affinity or low latency. Launch Codex CLI with separate profiles for trusted local project folders.

[Read the account tools guide](docs/ACCOUNT-TOOLS.md)

**Antigravity setup** — Sign in to Antigravity with your linked Chrome profile. If Orbit cannot find the CLI, it downloads the Windows x64 binary directly from Google (about 320 MB), verifies its SHA-512 digest, and continues automatically. Switching to a saved session also triggers setup if needed.

**Upgrading to v0.6.17** — On v0.6.6–v0.6.16, approve the update and Orbit will restart automatically. On v0.6.2–v0.6.5, click the version in the sidebar, select **Update Orbit**, then close and reopen Orbit manually. On v0.6.1 or earlier, download the executable above. Orbit checks GitHub at startup and every six hours, waits for your approval and verifies the SHA-256 digest before installing. Optional Authenticode signature enforcement can be enabled at build time with `ORBIT_REQUIRE_SIGNED_UPDATES=1`.

<details>
<summary>Verify the unsigned Windows executable</summary>

This build has no publisher signature. [Microsoft Defender SmartScreen](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation) may display a warning. A matching hash confirms the file matches this release. Follow your organization's security policy if Windows blocks the file.

Run this command in PowerShell from the download folder and compare the result with the SHA-256 digest below.

```powershell
(Get-FileHash .\Orbit.exe -Algorithm SHA256).Hash
```

`6DCBDE3D63996E1F8FCE8C6AD3BEB8FBD3DEBD880938F82BFA4EA8F851F85EC2`

</details>

## Choose how to connect

| | Direct Switch | Local Router |
| --- | --- | --- |
| How it works | Writes the selected connection to the app’s configuration. | Routes requests through `127.0.0.1:15721` by default. |
| When to use it | You want to use one connection and close Orbit. | You want protocol conversion, retries, or fallback providers. |
| Keep Orbit running? | No | Yes |

<table>
  <tr>
    <td width="50%"><a href="docs/images/providers.png"><img src="docs/images/providers.png" alt="API provider search and filters in dark mode"></a></td>
    <td width="50%"><a href="docs/images/router.png"><img src="docs/images/router.png" alt="Local Router endpoints, fallback chains, and retry settings"></a></td>
  </tr>
  <tr>
    <td><strong>API providers</strong><br>Search by name or filter for local, official, or custom connections.</td>
    <td><strong>Local Router</strong><br>Set fallback order, timeouts, and retries. Check provider health in one place.</td>
  </tr>
</table>

## Supported apps

| App | Account management |
| --- | --- |
| Antigravity | Link a Chrome profile for sign-in. Orbit uses the `agy` CLI for status and quota checks. Optional [Desktop task recovery](docs/ACCOUNT-TOOLS.md#antigravity-desktop-task-recovery) can request continuation after a quota error. |
| Codex | Manage sessions stored in `~/.codex/auth.json`. |
| Claude Code | Save credentials and the `oauthAccount` entry in `~/.claude.json`. |
| Gemini CLI | Manage CLI sessions and the list of Google accounts. |
| OpenCode | Manage sessions from `~/.local/share/opencode/auth.json`. |
| Claude Desktop | Open the sign-in page in the linked Chrome profile. Claude Desktop manages its own session. |

**Antigravity plan labels.** Orbit matches the account email to the CLI’s `plan_tier` at sign-in or when switching accounts. If the CLI omits the tier, Orbit may estimate it from quota and token usage. **Pro / Ultra** means the available data cannot distinguish the two plans. Select the label to choose manually or return to automatic detection.

## Account limits

Open **Accounts** for an app. The meters show what is **left**. Select **Refresh** to check again. Orbit checks saved Codex, Gemini CLI and supported OpenCode accounts when the panel opens and every two minutes while it stays open (every 45 seconds when Antigravity quota drops to 20% or lower). Requests use the saved session or provider key with its corresponding service. If access has expired, sign in again. A missing reading does not mean zero.

- **Codex** shows ChatGPT usage windows, resets and available credits. If the CLI is missing, the first Chrome sign-in downloads the official Windows x64 CLI (about 393 MiB) into Orbit’s local folder and verifies its SHA-256 before use.
- **Claude Code** uses the [Claude Code status line](https://code.claude.com/docs/en/statusline). Select **Enable sync**, restart Claude Code and use it normally. This optional setting adds a command pointing to Orbit.exe in `~/.claude/settings.json`. Existing status lines are preserved. Disable sync before moving Orbit.exe. Orbit stores the latest reported limits locally and displays the observation time. An expired window is omitted.
- **Claude Desktop** reads local usage history every 30 seconds while the panel is open. Five-hour and weekly percentages appear by organization when available, without Claude Code or sync. Desktop history does not identify Chrome accounts or report reset times. Orbit hides readings older than an hour. If no data appears, check **Settings → Usage** in Claude Desktop. Optional Claude Code sync remains available for matching email cards.
- **Gemini CLI** shows the available model buckets, remaining amounts or percentages, and reset times reported by Google Code Assist. Access depends on a valid OAuth session and a configured project.
- **OpenCode** displays [Go](https://opencode.ai/docs/console/go) rolling, weekly and monthly limits, ChatGPT limits through Codex CLI for OpenAI OAuth, OpenRouter key caps and DeepSeek balances. Other providers may not expose limits. Orbit identifies unsupported entries separately.

## Workspace and usage

- **MCP & Skills** lets you manage MCP servers, skills, and system prompts for each app.
- **Tokens & costs** combines local usage counters with requests sent through the router. Costs are estimates.

## Local data and backups

Orbit stores configuration and sessions in `%LOCALAPPDATA%\OrbitDirect`. Windows DPAPI protects saved session data under your Windows account. JSON exports exclude sessions and omit API keys by default.

If Orbit cannot read the session store, keep the original `.dat` files and check Windows file permissions before restoring a backup.

## Build and test

<details>
<summary>Windows prerequisites, build commands, and checks</summary>

Install Rust with the MSVC toolchain, Visual Studio C++ Build Tools, WebView2 Runtime, Node.js 22, and npm. Run the following commands in PowerShell from the repository root. The packaging script replaces `Orbit.exe` in that directory.

```powershell
npm ci
npm test
npm run build
cargo fmt --manifest-path src-tauri/Cargo.toml --check
cargo clippy --manifest-path src-tauri/Cargo.toml --locked --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml --locked
npx tauri build --no-bundle
powershell.exe -NoProfile -File .\package.ps1
powershell.exe -NoProfile -File .\smoke.ps1 -Build release
powershell.exe -NoProfile -File .\login-smoke.ps1 -Build release
powershell.exe -NoProfile -File .\accounts-smoke.ps1 -Build release
powershell.exe -NoProfile -File .\accounts-smoke.ps1 -Build release -SessionRotation
```

Use <code>package.ps1 -Stage</code> to package into <code>src-tauri/target/package</code> while your existing copy runs. To sign a release, set <code>ORBIT_SIGN_CERT_SHA1</code> to the thumbprint of your trusted code-signing certificate in the current user's Personal store. Windows SDK SignTool signs with SHA-256 and requests a timestamp. Packaging stops on certificate, timestamp, or signature failure. Keep private keys outside the repository.

The Tauri build remaps local Rust source paths to `/build`. Running `cargo build` directly bypasses that configuration. The packaging script checks for local paths before replacing the executable.

There are twelve opt-in Rust tests. Select a test by name after checking its prerequisites.

- **Windows Desktop checks (3)**. The read-only `installed_agy_hub_preflight` needs Antigravity Desktop running without an independent CLI. It checks the local hub and uses an isolated task database for the busy-to-idle transition. The read-only `installed_codex_desktop_preflight` verifies an open packaged window. Optional environment variables `ORBIT_TEST_REQUIRE_WRITER` and `ORBIT_TEST_EXTERNAL_CLI` also check writer lock ownership and a disposable CLI. `isolated_packaged_desktop_lifecycle` is restricted to a signed-out Windows Sandbox guest. It requests a normal exit and checks that a thread link opens a new packaged window.
- **Download tests (2):** `accounts::codex_install::isolated_install_login` (~393 MiB), `google::cli_install::isolated_download` (~320 MiB).
- **Local CLI / fixture tests (3):** `accounts::codex_login::codex_login_url_without_browser`, `accounts::codex_quota::isolated_codex_quota`, `accounts::codex_resume::platform::native::isolated_resume_window` (run via `tests/codex-resume-ui.ps1` or `tests/codex-resume-smoke.py`).
- **Live account / network tests (4):** `google::live_quota_read_only`, `google::live_unlabelled_quota`, `google::live_verified_tier`, `updates::tests::live_github_metadata`.

Some opt-in tests access a live account. Run an individual test with `cargo test --manifest-path src-tauri/Cargo.toml --locked TEST_NAME -- --ignored --test-threads=1`. For automatic multi-account recovery, pass `auto-chain` to the Python smoke test. It holds a separate queued message, then releases it and verifies the conversation ID, context, turn order and submission count through two automatic switches.

After packaging, `cargo clean --manifest-path src-tauri/Cargo.toml` removes Rust build artifacts. The next build recompiles dependencies.

</details>

## License and credits

Developed by **Duy Thiết** · Copyright © 2026 · [GNU GPL version 3 only](LICENSE)

When distributing binaries, provide the corresponding source under GPLv3. Third-party logos retain their [original licenses and attribution](public/brands/SOURCES.txt). The interface draws inspiration from [CC Switch](https://github.com/farion1231/cc-switch) and 9Router.
