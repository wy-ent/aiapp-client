<p align="right">
  <strong>English</strong> | <a href="README.zh-CN.md">中文</a>
</p>

# aiapp

> **Let AI build working apps for you — software, office assistant, coding, smart AI, all in one.**
> Native desktop client (not a browser wrapper), and one person counts as a whole team.
> Repository: [https://github.com/wy-ent/aiapp-client](https://github.com/wy-ent/aiapp-client)
> New contributors: start with [MAINTAINING.md](MAINTAINING.md) and [CONTRIBUTING.md](CONTRIBUTING.md); for architecture see [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

---

## Screenshots

<img src="assets/screenshots/ai-home.png" alt="The AI page: just say what you want">

**AI page** · just say what you want; projects and chats on the left

<img src="assets/screenshots/multi-project.png" alt="Multiple projects and sub-projects">

**Multiple projects and sub-projects** · several repositories in one workspace, each repository opened as a sub-project under the main project with its own chats

<img src="assets/screenshots/code-mode.png" alt="CODE mode: workbench and chat side by side">

**CODE mode** · file tree, editor, terminals, chat docked on the right

<img src="assets/screenshots/ai-team.png" alt="AI team group chat">

**AI team** · several members in one group, each with their own plan

<img src="assets/screenshots/team-market.png" alt="Team market">

**Team market** · one-click install of apps inside the organisation

<img src="assets/screenshots/my-apps.png" alt="My apps">

**My apps** · open, keep editing, export a backup

<img src="assets/screenshots/project-detail.png" alt="Project detail">

**Project detail** · team, memory, requirements and artifacts on one page

<sub>Screenshots are rendered offscreen by the desktop client itself, in the dark theme (`AIAPP_SNAPSHOT_THEME=dark AIAPP_SNAPSHOT_SCENARIO=<scenario> cargo run --features snapshot -- --snapshot`) — the real UI, not mockups.</sub>

---

## What it is

aiapp is an AI hub on your computer. It does two things:

1. **You don't need to know how to code to build real software.** Describe what you want in plain words — "an order system where I can place orders, check stock and print a monthly report", "a sales report by region and month showing revenue, margin and target attainment" — and what you get is not a toy: it takes orders, does the maths, holds the data and produces reports. Open it and it works. And it does not stop at your computer: **the same system opens on desktop, in the browser and on a phone, and runs on Android head units and TV boxes too** — you never rebuild it per platform.
2. **People who do write code get their workbench too.** Click **CODE↗** in the top right for **CODE mode**: file tree, editor, terminals and Git are all there with the chat column docked on the right (see section 3 below).

You used to buy two tools and learn two sets of habits for this. Now it is one app, one window, one chat box.

**Who uses it**: shop-floor supervisors, admin staff, sales, teachers, small business owners, teams with no engineering resources — and developers who are a team of one.

---

## Why aiapp

- **Fast**: a native desktop UI — click and it is there. Cold start reaches a usable composer in under two seconds; switching chats, screens and themes or scrolling a long conversation never drops a frame.
- **Light**: no bundled browser engine. With the same project open, resident memory is roughly half of what VS Code or Cursor (Electron-based editors) need.
- **Small**: the whole client is one native program, not a hundred-megabyte application bundle. Install it, get one icon, double-click and go.
- **Zero setup**: no database to install, no server to start, no sign-up, no keys to hunt for. Fill in one model endpoint and you can start working.
- **It really works**: this is not a chat toy. It reads your files, edits your code, runs commands and commits to Git — and then tells you which files it touched.

---

## Highlights

### 1. Say it in plain words, and keep refining out loud

- **One sentence to start**: describe the thing you want. No mockups, no spec documents, no jargon. Order flows, stock ledgers, monthly reports, customer follow-ups, approval forms, data dashboards — any business system you can think of starts from one sentence.
- **Change it on the spot**: not happy? keep talking — "add a date filter", "auto-sum the amount", "split the report by region", "the buttons are too small on a phone". It fixes it right there instead of starting over.
- **The result is one file**: everything lives in a small file (usually tens of KB). Double-click to open it, send it to a colleague and they can open it too — no environment to set up, no network needed.
- **Apps have a home**: "My apps" lists what you built — open it, keep editing it, export a backup; publish to the Marketplace so others can use it directly.
- **Build once, run on four platforms**: the same system opens on **desktop** (native window), in the **browser** and on a **phone** (iOS / Android), and runs on Android head units and TV boxes as well — data still gets saved, reports still get produced, and you never build it twice.

### 2. Native desktop: faster than a browser shell, and leaner too

Most AI editors are "a web page stuffed in a window": one window equals one Chrome tab, several hundred megabytes of memory before you even start working.

aiapp paints its main window **natively** (GPUI, in Rust) and never runs a browser engine inside it. A separate window is created only when you actually preview a result or open a mini app, and closing it gives the memory back.

| | Electron-based editors (VS Code / Cursor etc.) | aiapp desktop |
|---|---|---|
| How the UI is drawn | a Chrome instance inside the window | painted natively, no browser in the main window |
| Resident memory | typically 500 MB+ with a project open | roughly half of that |
| Install size | usually a 100 MB+ application bundle | one native program, an order of magnitude smaller |
| Time to usable | wait for the window, wait for extensions | opens in a second, responds the moment you click |
| How previews run | handed to the browser | created on demand, closed when done |

**How that feels**: transitions when switching screens, long conversations that scroll smoothly, several terminals that do not stutter, a file tree that lists instantly in a project with thousands of files.

### 3. And yes — it also has a CODE mode

Click **CODE↗** in the top right and the same window becomes a code workbench: file tree on the left, code editor in the middle, chat on the right, with terminals, Git and remote SSH alongside. Click **AI↗** in the top left to go back — both sides share the same conversations and the same data. Handy for people who write code; easy to ignore if you don't.

### 4. The AI doesn't just chat, it actually does the work

- **Edits files, runs commands**: ask it to change something and it changes it; ask it to run tests and it runs them. A command that hangs or that you cancel takes its whole process group down with it, leaving no strays behind.
- **You set how much rope it gets**: read-only / ask / auto-edit / full access. The default "ask" raises a confirmation card first, so it only touches things once you nod.
- **You can see what changed**: the files touched in this turn are listed above the composer; open one for a diff, so nothing gets rewritten behind your back.
- **It plugs into external tools**: configure it once and you can put a command-line AI such as Codex or Claude Code to work as a team member, with its thinking and command output shown live.
- **It connects to the services you already use**: WeCom, Feishu, DingTalk, GitLab, GitHub, Jira — connect them in settings, then switch them on per conversation and let it look things up, change things and open tickets.

### 5. Not one model — a whole team of them

- **Five roles on staff**: product manager, designer, front-end, back-end and QA. Talk to one of them, or pull several into a group — they speak in turn, hand work to each other with `@`, and finally the lead carries the conclusions into real edits.
- **Several models under one roof**: multiple models can be configured under the same endpoint; switch them by group inside a chat, dial how hard they should think, and it all survives a restart.
- **Any model you like**: anything OpenAI Chat Completions compatible works (Aliyun Bailian, Tencent Hunyuan, your own deployment) — fill in the endpoint and key and go; it also lists models for you and tests connectivity.
- **It doesn't get dumber the longer you talk**: context usage is measured and can be compressed in one click; timeouts, failures and rate limits are tracked per model, so you can see at a glance which one is flaky.

### 6. It gets to know you, and remembers the rules

- **Global memory**: write down the things you keep repeating ("all our quotes include tax", "keep answers short") once and every conversation remembers them.
- **Projects grow a memory of their own**: reusable practices that come up in a conversation (how to do something, what must never be done) are stored in the project and carried into the next chat; a stored item can be undone.
- **Requirements and to-dos live in the project**: you and the AI can both add them; ticked items are sent along with your message, and the unticked ones stay on its mind.
- **Mockup first** (a built-in rule): for a new screen or module it first shows a hand-written single-file HTML mockup (light and dark, no external assets) and asks "start implementing / confirm requirements / don't implement" — it does not touch your code until you say go.
- **Practices are reusable**: a set of built-in practices (how to write code, how to name things, how to simplify logic) can be pulled into the current message with `/`; your own live in `~/.aiapp/skills/`.

### 7. Projects, files and output, all on one page

- **Multi-repo workspaces and sub-projects**: a workspace can hold several repos, and any repo can be opened as a sub-project of its own; the sidebar groups and collapses them and colours project names automatically.
- **Six tabs on the project page**: team, memory, requirements and to-dos, capabilities, files, output — the whole project on one page.
- **The right dock, always there**: preview (built-in browser), terminal, files and Git share one column you can drag to resize; the preview can move into its own window on a second monitor.
- **Files mentioned in a message open in one click**: no need to dig through the file tree.
- **Comfortable to look at**: light / dark / deep blue / eye-care green / follow system, Chinese and English UI, adjustable sidebar width and composer height.

### 8. Runs on your own computer; the team edition scales up

- **Standalone edition (default)**: no sign-up, no login, no network needed (except for calling your model); apps, conversations and settings all stay on your machine.
- **Team edition**: multi-user and multi-org, an admin console (users, app review, prompts, SSO, content compliance, usage stats) and an in-org marketplace; **expiry turns it read-only instead of locking you out**, renewal reminders, **export always available**, and the exported bundle imports back into the standalone edition.
- **Light to deploy**: the backend is one binary with both the API and the web frontend inside; SQLite by default (zero config) or PostgreSQL; artifact storage on local disk, Tencent COS or Aliyun OSS.

---

## How it works

```
Say  —  describe what you need in plain words
Try  —  open it right there and click around
Use  —  keep refining, then export it or share it
```

That's all of it. There is no fourth step.

---

## Quick Start

```bash
# 1. Backend (unified API + embedded web frontend) → http://localhost:8080
#    Default admin: admin / admin123
cargo run -p aiapp-server
```

```bash
# 2. Web client (Vue 3 + Vite)
cd crates/server/web/frontend
npm install
npm run dev      # browser preview: http://localhost:5273
npm run build    # emits dist/
```

```bash
# 3. Desktop client (native GPUI shell, macOS / Windows / Linux)
#    The main window is painted natively; previews / mini apps create a WebView window on demand
cd crates/desktop
cargo run                         # opens in AI mode
cargo run -- --mode=developer     # open CODE mode (the code page) directly
cargo run -- --choose-mode        # show the mode selector
./scripts/package-macos.sh        # macOS: assemble aiapp.app that accepts dropped files
```

```bash
# 4. Native mobile
# iOS: create an App target in Xcode and add the sources under mobile/ios/AiappClient
cd mobile/android && ./gradlew :app:assembleDebug
```

Docker Compose:

```bash
docker compose up -d
```

Release (GitHub Actions, triggered by tag):

```bash
# dev build: also creates a Release, just marked as a Pre-release (does not take "Latest")
git tag -a v0.1.0-dev -m "aiapp desktop 0.1.0-dev"
git push origin v0.1.0-dev

# stable: builds macOS(arm64/x64) + Windows + Linux and creates a GitHub Release
git tag -a v0.1.0 -m "aiapp desktop 0.1.0"
git push origin v0.1.0
```

Every tag creates a Release, with the build output attached directly — no zip wrapper: macOS gets a dmg containing `aiapp.app`, Windows gets `aiapp-windows-x64.exe`, Linux gets the `aiapp-linux-x64` binary plus `aiapp.desktop` and `aiapp.png`. Tags containing `-dev` / `-alpha` / `-beta` / `-rc` publish a Pre-release; a plain version tag publishes a full Release. The tag must point at a commit that contains `.github/workflows/desktop.yml`, otherwise GitHub finds no workflow to run.

The CNB repository (`https://cnb.cool/wyent/aiapp-client`) is kept in sync with GitHub by dual push: run `./scripts/setup-cnb-remote.sh` in the repo root and it adds a second pushurl to `origin`, so a single `git push` updates both GitHub and CNB (the mode is explained at the top of the script). The client's "Settings › About › Version & updates" reads releases from the same pair: the download source can be Auto / GitHub / CNB, where Auto picks CNB inside China and GitHub elsewhere and falls back to the other one when unreachable.

## Prerequisites

- Rust 1.75+ (desktop needs Xcode Command Line Tools / WebView2; mobile needs Xcode / Android Studio + SDK)
- Node.js 18+ and npm (web frontend)
- [MoonBit toolchain](https://docs.moonbitlang.com) (auto-installed on first run; compiles generated apps)
- SQLite (default, zero config) or PostgreSQL (set `DATABASE_URL`)

---

## Technical overview

### App package and runtime

Generated output is a self-contained single-file app: a `.aiapp` package with an `aiapp.json` manifest plus the app code, typically a few KB to tens of KB. The host container provides storage, notifications and other base capabilities; the app only cares about UI and logic. Previews run only while open and release their resources when closed.

### Generation pipeline

Natural language → generated project source → compile (MoonBit → WASM) → package into a `.aiapp` bundle. The host container is written in Rust.

### Layering rules

- **One backend interface**: every client (web, desktop, mobile) calls the `/api/*` routes of `crates/server`.
- **Native desktop rendering**: the GPUI client paints its main window natively and creates no WebView there; previews and mini apps use on-demand WebView windows.
- **Web is one codebase**: Vue 3 + Element Plus; the app runtime area hosts HTML apps inside a sandboxed iframe.
- **Native mobile**: SwiftUI (iOS) / Jetpack Compose (Android) reuse the same backend interface and the same HostApi contract (storage / notification / log / platform).
- **Runtime data outside the code**: SQLite, WASM artifacts and build projects all live under `DATA_DIR` (default `./data`, git-ignored). The source tree stays read-only; deployments mount that one directory.

### Layout

```
aiapp-client
├── crates/server         Backend: unified HTTP API + embedded web frontend (user side / admin console)
│   └── web/frontend/     Vue 3 + Vite (HostApi bridge / API client / Pinia / i18n / layouts)
├── crates/desktop        Desktop client (native GPUI: app / views / agent / chat / workspace / lsp / run / preview / remote / skill)
├── crates/aiapp-host     CLI runtime (inspect / validate / debug .aiapp packages)
├── mobile/               Native mobile
│   ├── ios/              SwiftUI app + AiappHostBridge (C-ABI)
│   ├── android/          Jetpack Compose app + AiappHostBridge (JNI)
│   └── include/          C-ABI header
├── docs/                 Architecture (EN / ZH), deployment, lifecycle, implementation records (plans/)
└── cmd/ + moon.mod       MoonBit source code for generated apps
```

In the desktop client one folder is one feature module: `app/` state and actions, `views/` screens, `agent/` conversation loop and tools, `chat/` conversation storage, `workspace/` file tree and Git, `lsp/` language service, `run/` run targets, `preview/` preview windows, `remote/` SSH, `skill/` skill catalog.

---

## Configuration

| Variable | Default | Description |
|----------|---------|-------------|
| `HOST` | `0.0.0.0` | Listen address |
| `PORT` | `8080` | Listen port |
| `DATA_DIR` | `./data` | Runtime data dir (database / artifacts / build projects) |
| `DATABASE_URL` | `sqlite://<DATA_DIR>/aiapp.db` | Database connection |
| `AUTH_SECRET` | — | JWT signing secret (required in production) |
| `PUBLIC_BASE_URL` | — | Public base URL (SSO callback, share links) |
| `ADMIN_PASSWORD` | `admin123` | Default admin password (change in production) |
| `STORAGE_BACKEND` | `local` | Artifact storage: `local`, `cos`, `oss` |
| `STORAGE_LOCAL_ROOT` | `<DATA_DIR>/storage` | Artifact root for the `local` backend |
| `AIAPP_LICENSE` | — | License token (or place `license.txt` in `DATA_DIR`) |
| `AIAPP_LICENSE_PUBKEY` | — | Ed25519 public key used to verify the license |
| `AIAPP_ENFORCE_LICENSE` | `false` | When `true`, generation requires a valid license |
| `AIAPP_SINGLE_USER` | `false` | Standalone mode: when `true`, requests run as the local admin without login |

After starting the standalone edition, open **Settings → Model API** and fill in Base URL, API key and model name to generate with your own model. The Base URL is OpenAI Chat Completions compatible; leave it empty to use `https://api.openai.com/v1`. See [docs/DEPLOYMENT.md](docs/DEPLOYMENT.md) for deployment details.

## Dependencies

This project depends on crates from [aiapp-lib](https://github.com/wy-ent/aiapp-lib):

- `aiapp-gen` — AI generation engine
- `aiapp-build` — WASM build toolchain
- `aiapp-format` — `.aiapp` package format
- `aiapp-engine` — WASM runtime
- `aiapp-render` — rendering layer + HostApi contract (mirrored 1:1 by `bridge.ts`, iOS `WebAppBridge.swift` and Android `WebAppBridge.kt`)

## Status

The core pipeline works end to end, with the desktop client as the main surface:

- ✅ Natural-language generation with directly runnable output
- ✅ Desktop (GPUI) and web clients: AI page / code page, multi-tab terminals, language service, Git, remote Linux, preview
- ✅ Custom agents and external CLIs (Codex, Claude Code), AI team direct chats and group chats
- ✅ Skills, connectors, project capability capture, project requirements and to-dos, global memory
- ✅ Marketplace, my apps, team space, admin console
- ✅ App package format and validation
- 🚧 Mobile adaptation in progress
- 🚧 Generation quality still being improved

The current goal is to **validate that "one sentence is enough to build a usable tool" actually holds** — not to be feature-complete.

## Contributing

Issues and pull requests are welcome. Please describe the scenario you are targeting — real use cases drive this project more than feature lists.

## License

Apache-2.0. Copyright (c) 2026 成都无影网络有限公司. See `LICENSE` and `NOTICE`.
