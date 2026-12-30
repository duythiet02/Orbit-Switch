# Orbit Switch press kit

[Website](https://duythiet02.github.io/Orbit-Switch/) · [Screenshot tour](../images/tour.gif) · [Facebook](facebook.png) · [Reddit](reddit.png) · [Product Hunt](product-hunt.png)

Screenshots show Orbit Switch v0.6.1 with an isolated sample profile and illustrative usage figures. Feature support varies by tool.

## Facebook

Which account is active, and how much quota is left? I built Orbit Switch to answer both questions for Antigravity without leaving my Windows desktop. It also brings Codex, Claude Code, Gemini CLI, OpenCode and Claude Desktop into the same workspace.

Take a look at the screenshots and download the free, open-source app at https://duythiet02.github.io/Orbit-Switch/

## Reddit

**I built a Windows app for switching AI coding accounts and configuring API fallbacks**

I wanted to check my Antigravity quota and manage my coding sessions without digging through config files. Orbit Switch is my take on that workflow. You can switch supported sessions directly or use a local router to define a fallback order for compatible APIs.

It is a GPL-3.0 project built with Tauri. Account support varies by tool, and the Windows build is unsigned. The README includes a checksum and a breakdown of how each integration works.

What would you want to inspect before trusting a session manager with your setup?

https://github.com/duythiet02/Orbit-Switch

## Product Hunt

**Orbit Switch** — Manage six AI coding tools from one Windows desktop

Switch supported accounts, check Antigravity quotas and configure API fallback chains. Orbit Switch is free and open source, with English and Vietnamese interfaces.

**Maker comment**

I built Orbit Switch because I kept losing track of which coding account was active. The screenshot tour shows the three views I use most. Which part of your workflow is still hard to manage?

https://duythiet02.github.io/Orbit-Switch/

## X

I built Orbit Switch to see my Antigravity quota, switch coding accounts and set API fallbacks in one Windows app. Free and open source. Take a look at the screenshot tour 👇

https://duythiet02.github.io/Orbit-Switch/

## Tracking growth

From the repository root with Node.js 22 or newer, run this PowerShell command after each campaign.

```powershell
node docs/press/metrics.mjs | Add-Content "$HOME/orbit-growth.csv"
```

If GitHub rate-limits unauthenticated requests, pass a fine-grained read-only token via `ORBIT_METRICS_TOKEN`:

```powershell
$env:ORBIT_METRICS_TOKEN = "github_pat_..."
node docs/press/metrics.mjs | Add-Content "$HOME/orbit-growth.csv"
```

Each row records UTC time, cumulative Orbit.exe downloads across public releases, stars and forks. Downloads count asset requests, not unique users or installs.
