# Orbit Switch 0.6.17

## Dashboard

Open **Dashboard** to review all six platforms. The refresh runs up to three checks concurrently. Codex and compatible API providers can report limits for saved sessions. Claude Desktop reports local organization data separately. Antigravity checks its active CLI account and labels the last measurement for each saved account with its original timestamp. An expired window does not imply a full quota.

Use **Web sign-in only** to open the provider's site in the selected Chrome profile without installing a CLI or replacing a local session. Use **Sign in now** for a CLI session. When Codex is missing, its separate preparation button can download and verify the CLI before you begin signing in.

## Codex API and ChatGPT

When Codex uses a custom API or Orbit Local Router, the Accounts panel shows **Using API**. The ChatGPT account that matches the local sign-in is labeled **Saved session**. Adding a backup account leaves the current connection in place.

- To change only the connection, select **Switch to ChatGPT**. Check the target file in **Preview changes** and select **Confirm changes**. Orbit restores the default OpenAI provider and clears the custom model selection. You may still need to sign in.
- To use a particular ChatGPT account, select **Switch** on its saved card. This also returns Codex to the OpenAI provider. Removing an API connection from Orbit alone does not change the provider in Codex.
- If a running Codex client still shows the old provider, finish your work and reopen the client. **Restore** rolls back configuration changes only. It leaves the current sign-in in place.

Orbit pauses automatic switching and task recovery while a custom API or Local Router is selected. If Orbit cannot read or parse `config.toml`, it also pauses recovery. Correct the file and reload the configuration before relying on automatic switching.

## Codex sessions

Use **Add from Chrome → Sign in now** to add an account. With the default OpenAI connection, your first sign-in becomes active. If you already have a Codex session, Orbit saves a different account or workspace as a backup without changing your active session. **Sign in again** on a backup also leaves the active account in place. Select **Switch** to change accounts manually, or enable **Auto-switch accounts & continue agent** for confirmed quota failures.

Save the account in Orbit once and leave Orbit running. Every 15 seconds, Orbit checks for changes to `%USERPROFILE%\.codex\auth.json`. When Codex writes a newer session that can be renewed, Orbit updates the encrypted copy for the same account and workspace. The Accounts panel can stay closed. The background check skips custom `CODEX_HOME` directories and never adds a new account.

If you sign out in Codex, Orbit keeps the saved card and leaves Codex signed out. To use a saved session again, select **Switch** on its card. A saved copy cannot restore access that OpenAI has revoked.

If a refresh fails, follow the message on the card.

- **Codex is managing the session.** Let the running client finish its renewal, then refresh the account in Orbit.
- **Temporary failure.** Check your connection and retry. If Orbit reports a storage error, check free space and write permissions for `%LOCALAPPDATA%\OrbitDirect`.
- **Renewal rejected.** Sign in again for the affected account. Keep the other saved accounts in place.

## Account tools

In Orbit, press **Ctrl + Shift + K** to open Google account tools. **Ctrl + Shift + H** masks names, email addresses and photos on account cards and in the sidebar. Close forms and check the screen before sharing. The shortcut does not redact operating system dialogs, log files or external applications.

- **Background refresh** polls the active Antigravity CLI account while Orbit is running. It checks every two minutes (every 45 seconds when remaining quota is 20% or lower), schedules an earlier check after a reset and backs off on quota errors. Sleeping or suspended Windows sessions can delay checks. The tray tooltip shows the lowest fresh remaining percentage.
- **Windows alerts** are optional. Windows may group notifications from the portable app under PowerShell. Clicking an alert brings Orbit to the foreground. No account address appears in the notification.
- **Forecast** estimates the first quota exhaustion time from two measurements at least five minutes apart in the same reset window. The estimate disappears when data is stale, the change is too small or a reset comes first.
- **Auto-switch** is off by default. Choose a threshold and optionally a model group. Both accounts need saved sessions and the same group label. Ungrouped accounts form one group. The destination must have all matching windows above the threshold, checked within one hour. Higher minimum quota wins. Ties favor the higher known plan, earlier reset and more recent reading. Switch attempts are spaced at least 60 seconds apart, and polling accelerates to every 45 seconds when remaining quota drops to 20% or lower. Enabling auto-switch temporarily enables background refresh and rotation (restored when turned off) while keeping Windows alerts independent. A deferral while the app is open allows another check at the next scheduled refresh.
- **Manual switching** updates the local session when you click **Switch**, even with the app or CLI open. Orbit leaves running clients open and does not start Auto Resume. A running client may keep its previous account in memory or write its session back to disk. Check the account in that client before continuing. Switching does not transfer a running task or grant access to another account's history.
- **Smart Safe Switch** checks for known local processes during automatic session changes. Antigravity can defer automatic switching while the app or CLI is open. Remote jobs, WSL, renamed binaries and custom wrappers may be invisible.
- **Antigravity CLI switching** is optional. In **Antigravity**, enable **Auto-switch accounts**, choose your threshold, then open **Account tools** and select **Allow CLI switching while Antigravity is open with no running or pending tasks**. Orbit checks local task status twice, including child agents, without reading conversation text. An independent CLI, a change in the monitored processes or an unreadable task database postpones a switch. To request a continuation after a quota error, enable [Desktop task recovery](#antigravity-desktop-task-recovery) separately.
- **Manual CLI resume** (Codex) and **Resume a task** (other apps) let you reopen saved work from the original trusted folder. OpenCode uses `/sessions` and Antigravity requires the conversation ID. Claude Desktop uses its own history.
- **Codex Desktop prerequisites.** Use the packaged Windows app, the default local Codex profile, a visible Desktop window and a saved backup account authorized for the conversation. Keep Orbit running. Enable **Auto-switch accounts & continue agent**. An ordinary network error or temporary rate limit does not start recovery.
- **Codex backup order.** Auto Pool checks all saved backups and skips blocked accounts or accounts with any exhausted quota window. It picks the earliest upcoming reset across the available windows. Accounts with no known upcoming reset come last. Ties follow the saved account order, regardless of plan or remaining percentage.
- **Waiting and stopping.** Independent CLIs, unfinished tasks and queued messages postpone the countdown. Orbit rechecks the failed turn and the owning process before requesting exit. If Desktop cannot exit normally, check for an open dialog and re-enable monitoring after resolving it. Orbit never force-kills Desktop. If a conversation cannot be verified after reopening, check the active account and message queue before retrying. A new turn cannot resume an interrupted tool process at the same instruction.
- **Test coverage.** Quota errors and account responses are simulated locally in the multi-account test. The Codex app-server, task history, queue and Orbit UI run in a disposable profile. A live two-account Desktop quota event has not been verified.
- **Codex Smart Auto Resume** (optional, Codex Desktop only) can send conversation context to a backup account. Use only accounts authorized for that work. Orbit watches one active local Codex thread (for up to 8 hours) or runs in continuous **Auto Pool** mode across actively held threads. Per-task recovery chains persist across restarts to avoid ping-ponging accounts for the same turn and reset automatically when the user starts a new turn. Before closing Codex Desktop, Orbit checks for external Codex CLIs (without blindly skipping shells opened inside Desktop) and shows a global countdown banner (**Switch now**, **Wait until idle**, or **Cancel**). If backups are depleted or unreadable, Orbit reports the specific wait reason per thread without blocking other threads or new backups. Atomic receipts (`persist_noclobber`) track lifecycle stages (`pre_close`, `swapping`, `swapped`, `submitting`, `committed`, `ambiguous`, `canceled`, `blocked_other`, `failed_before_submit`) so pre-close stale claims recover cleanly after a crash while swapping/submitted/ambiguous turns never duplicate. Codex CLI manual resume also supports explicit thread UUIDs (`codex resume <UUID>`).
- **Cancel OAuth sign-in**: while waiting for Chrome confirmation, use the **Cancel** / **Cancel sign-in** button (or close Orbit) to abort the active CLI sign-in helper and restore the previous saved session.
- **Background switching** requires background refresh and permission to switch in the background. Keep Orbit running. With CLI switching off, Orbit waits until Antigravity and its CLI have exited.
- **Other account panels** have independent seven-day recycle bins. Restore returns a saved card to its list without making it active. Orbit refuses to replace an existing card with the same ID.
- **Recycle bin** retains a removed Google card and its saved session in the Windows user’s encrypted account store for seven days. Expired entries are pruned on the next account store update. The history keeps the last 50 events separately. Restoring an expired sign-in can still require authentication.

## Antigravity Desktop task recovery

1. Save at least two Google sessions and keep only accounts authorized for the same work in each group. Ungrouped accounts share a group. Continuing can share the original conversation and project context with the backup account.
2. Enable **Auto-switch accounts**, background refresh, background switching and CLI switching. Under **Account tools**, select **Resume the same task in Antigravity Desktop when quota runs out**. Keep Orbit running at the same location.
3. Orbit adds an `orbit-switch-desktop` entry to Google's [native Stop hooks](https://antigravity.google/docs/hooks/#stop) in `~/.gemini/config/hooks.json`. Clear the checkbox before moving or deleting Orbit.exe to remove the entry.

When Desktop reports a quota error, Orbit verifies the local Desktop process, original conversation and user turn, then checks the failing model family's quota. The current quota must be exhausted. Orbit chooses the saved backup in the same group with the highest remaining minimum across matching windows. If every backup is at or below the background switch threshold, recovery can still use one with a fresh positive balance in every matching window. Orbit checks the new CLI identity and quota before returning a single continuation request through that same hook. It never closes Desktop, types into the editor or opens a second conversation.

**Select Continue on the welcome screen after automatic switching** is a separate opt-in for accounts saved when you enable it. Orbit restores Antigravity Desktop if minimized and asks Windows to bring it to the front. It accepts the English **Before you get started** form only when both options are already checked. This allows Google to use your interaction data and send email updates under the [Antigravity terms](https://antigravity.google/terms) and [Google Privacy Policy](https://policies.google.com/privacy). Orbit checks the window, form and links before selecting Continue once per distinct form. Review any changed form yourself. Turn this setting off and back on to include newly saved accounts.

During a quota stop, leave the original conversation open. Orbit waits for the welcome screen to close and the original conversation and its message box to become visible. Only the original Stop hook can request continuation. If Windows denies focus or the task changes, Orbit will not type or send a follow-up message.

Cancellation, other active tasks, missing status, a separate CLI or an already continued turn prevent recovery. An encrypted local record of recent turn identifiers prevents repeat attempts. Orbit does not read the transcript for this check. The hook cannot recover a turn that already stopped before it was enabled. If Desktop does not deliver a qualifying event or keeps its previous sign-in, check the account and task manually. A continuation request does not confirm that the task finished.

## Codex CLI projects

Enter a trusted local project directory in **Codex CLI project profiles**. Each canonical folder gets its own persistent CODEX_HOME below OrbitDirect/projects. Sign in separately on first use. The CLI manages its own file-based credentials. Protect these folders and exclude them from public archives. This feature requires a native Codex executable.

## Account index recovery

Orbit keeps an encrypted copy of the Google account index in the same Windows profile. If Orbit cannot read the primary index, it offers to restore the copy. The original damaged file is retained for diagnosis. Recovery excludes the recycle bin and cannot reconstruct a damaged session vault. Treat all account files, including damaged copies, as private. Duplicate email entries block automatic rotation until resolved.

## Local Router

Ordered routing preserves the configured fallback order. Round robin rotates the first eligible step. Low latency compares median successful request times per provider and model from the last 15 minutes of in-memory logs. Session affinity uses a stable `X-Orbit-Session` header or `prompt_cache_key`, while **Affinity scope → By API key** pins per client credential. **Cache-first** keeps sticky routing and performs a short 429 grace retry on transient rate limits while rotating immediately on hard quota exhaustion (`QUOTA_EXHAUSTED`, `usage_limit_reached`, etc.) using authoritative server reset timestamps.

Enable **Codex OAuth Pool** or **Gemini CLI OAuth Pool** (or select `oauth:codex` / `oauth:gemini_cli` / individual saved accounts directly in Combo steps) to rotate saved OAuth accounts with zero app restarts, single-flight token refresh, quota reserve filtering, adaptive-TTFT **Stream Peek** before committing SSE headers, and `/backend-api/codex/responses` + `/v1/responses/compact` + `/orbit/status` endpoints.
