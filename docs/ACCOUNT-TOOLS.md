# Orbit Switch 0.6.8

## Dashboard

Open **Dashboard** to review all six platforms. The refresh runs up to three checks concurrently. Codex and compatible API providers can report limits for saved sessions. Claude Desktop reports local organization data separately. Antigravity checks its active CLI account and labels the last measurement for each saved account with its original timestamp. An expired window does not imply a full quota.

Use **Web sign-in only** to open the provider's site in the selected Chrome profile without installing a CLI or replacing a local session. Use **Sign in now** for a CLI session. When Codex is missing, its separate preparation button can download and verify the CLI before you begin signing in.

## Account tools

In Orbit, press **Ctrl + Shift + K** to open Google account tools. **Ctrl + Shift + H** masks names, email addresses and photos on account cards and in the sidebar. Close forms and check the screen before sharing. The shortcut does not redact operating system dialogs, log files or external applications.

- **Background refresh** polls the active Antigravity CLI account while Orbit is running. It checks every five minutes, schedules an earlier check after a reset and backs off on quota errors. Sleeping or suspended Windows sessions can delay checks. The tray tooltip shows the lowest fresh remaining percentage.
- **Windows alerts** are optional. Windows may group notifications from the portable app under PowerShell. Clicking an alert brings Orbit to the foreground. No account address appears in the notification.
- **Forecast** estimates the first quota exhaustion time from two measurements at least five minutes apart in the same reset window. The estimate disappears when data is stale, the change is too small or a reset comes first.
- **Auto-switch** is off by default. Choose a threshold and optionally a model group. Both accounts need saved sessions and the same group label. Ungrouped accounts form one group. The destination must have all matching windows above the threshold, checked within one hour. Higher minimum quota wins. Ties favor the higher known plan, earlier reset and more recent reading. Switch attempts are spaced at least 15 minutes apart. A deferral while the app is open allows another check at the next scheduled refresh.
- **Smart Safe Switch** checks for known local Windows processes before replacing a saved session. Finish or save the task, exit the app and CLI, then retry a manual switch. For saved work, open Resume a task in the original trusted folder and confirm the account before sending another message. OpenCode uses /sessions and Antigravity requires the conversation ID. Claude Desktop uses its own history. Remote jobs, WSL, renamed binaries and custom wrappers may be invisible. Orbit cannot transfer live tasks or grant access to another account’s history.
- **Background switching** also requires Background refresh and separate consent in Account tools. Orbit must stay running. The switch is deferred if Antigravity or its CLI is running. The background operation never closes the desktop application.
- **Other account panels** have independent seven-day recycle bins. Restore returns a saved card to its list without making it active. Orbit refuses to replace an existing card with the same ID.
- **Recycle bin** retains a removed Google card and its saved session in the Windows user’s encrypted account store for seven days. Expired entries are pruned on the next account store update. The history keeps the last 50 events separately. Restoring an expired sign-in can still require authentication.

## Codex CLI projects

Enter a trusted local project directory in **Codex CLI project profiles**. Each canonical folder gets its own persistent CODEX_HOME below OrbitDirect/projects. Sign in separately on first use. The CLI manages its own file-based credentials. Protect these folders and exclude them from public archives. This feature requires a native Codex executable.

## Account index recovery

Orbit keeps an encrypted copy of the Google account index in the same Windows profile. If Orbit cannot read the primary index, it offers to restore the copy. The original damaged file is retained for diagnosis. Recovery excludes the recycle bin and cannot reconstruct a damaged session vault. Treat all account files, including damaged copies, as private. Duplicate email entries block automatic rotation until resolved.

## Local Router

Ordered routing preserves the configured fallback order. Round robin rotates the first eligible step. Low latency compares median successful request times per provider and model from the last 15 minutes of in-memory logs. Session affinity uses a stable X-Orbit-Session header or prompt_cache_key. Without either, it preserves ordering. Use an opaque non-secret session identifier. A change of provider can still occur when a provider fails or the candidate list changes.
