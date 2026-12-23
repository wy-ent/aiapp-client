<p align="right">
  <strong>English</strong> | <a href="README.zh-CN.md">中文</a>
</p>

# aiapp

> New contributors: start with [MAINTAINING.md](MAINTAINING.md) and [CONTRIBUTING.md](CONTRIBUTING.md).

> **Cross-platform AI app platform client · Say one sentence, get a working app.**
> Repository: [https://github.com/wy-ent/aiapp-client](https://github.com/wy-ent/aiapp-client)

aiapp is a tool that generates applications from natural language.

Describe what you need — "a table to track customer follow-ups", "a dashboard showing weekly defect rates" — and it generates an app you can open and use right away. No coding, no server setup.

The result is not a code snippet. It is a complete, runnable package: double-click to open, store data, share with colleagues.

It is built for people who need small tools at work but have no engineering resources: shop-floor supervisors, admin staff, sales, teachers, small business owners.

---

## The problem it solves

Most people have a handful of "Excel barely works but it hurts" routines:

- Manually merging shift reports every week, pasting until midnight
- Customer records scattered across chat, spreadsheets and notebooks — gone when someone leaves
- A simple intake form that IT can only deliver in three months

These needs are too small for custom development and too specific for off-the-shelf software. aiapp fills that gap: **say one sentence, use it five minutes later.**

---

## What it does

**Generate** — describe the need in plain language and get a runnable app; keep refining by conversation ("add a date filter", "auto-sum the amount"); every app is a standalone file you can export, back up, or send to someone.

**Run** — the same app opens in a browser, the macOS / Windows desktop client, Android / iOS, and HarmonyOS. Car head units and TV boxes run it directly when the system is Android-based; non-Android systems will be covered later by the custom-drawn engine. Generate once, run everywhere.

**Continue on another device** — a form half-filled on the desktop opens on your phone at exactly that row; a daily report board built on the laptop can be pushed to the meeting-room screen in one click. Progress, data and position travel with you — the session is migrated, not restarted.

**Manage** — my apps (view, run, edit, export), a marketplace for apps others shared, and a team space for sharing inside an organization.

---

## How it works for a user

```
Describe the need in one sentence
      ↓
Generate the app (UI and logic written automatically)
      ↓
Open it in the client and try it
      ↓
Keep talking until satisfied
      ↓
Export as a standalone app, or share with colleagues
```

Three steps: **say it, try it, use it.**

---

## Quick Start

```bash
# 1. Backend (unified API + web marketplace) → http://localhost:8080
#    Default admin: admin / admin123
cargo run -p aiapp-server
```

```bash
# 2. Web client (Vue 3 + Vite)
cd crates/vue/frontend
npm install
npm run dev      # browser preview: http://localhost:5273
npm run build    # emits dist/
```

```bash
# 3. Desktop client (native GPUI shell, macOS / Windows / Linux)
#    The main window is painted natively with GPUI; previews use on-demand WebView windows
cd crates/desktop
cargo run                         # first launch enters normal mode
cargo run -- --mode=developer     # enter developer mode directly
cargo run -- --choose-mode        # show the V0 mode selector
```

> The legacy Vue + Tauri shell lives in `crates/vue/src-tauri` and is no longer the default desktop entry; `crates/vue/frontend` still serves the browser version and market/admin pages. `./dev.sh desktop` now launches the GPUI client.

```bash
# 4. Native mobile
# iOS: create an App target in Xcode and add the sources under mobile/ios/AiappClient
cd mobile/android && ./gradlew :app:assembleDebug
```

Docker Compose:

```bash
docker compose up -d
```

## Prerequisites

- Rust 1.75+ (desktop needs Xcode / Visual Studio; mobile needs Xcode / Android Studio + SDK)
- [MoonBit toolchain](https://docs.moonbitlang.com) (auto-installed on first run)
- SQLite (default, zero config) or PostgreSQL (set `DATABASE_URL`)

---

## Technical overview

### App package

Generated output is a self-contained single-file app (an `.aiapp` package with an `aiapp.json` manifest plus the app code). Typically a few KB to tens of KB, with no external CDN and no backend required to run.

### Runtime

Apps are hosted by a container: the GPUI desktop client paints its main window natively and opens WebView only on demand for preview/mini-program windows; native WebView on mobile; a plain browser tab on web. The container supplies storage, notifications and other base capabilities; the app only cares about UI and logic.

### Generation pipeline

Natural language → generated project source → compile → package into an app bundle. Core language is MoonBit; the host container is Rust.

### Layout

```
aiapp-client
├── crates/server         Backend: unified HTTP interface + embedded web market frontend
├── crates/desktop        Desktop client (native GPUI shell: normal / developer modes, on-demand WebView previews)
├── crates/vue            Web client and legacy desktop shell
│   ├── frontend/         Vue 3 + Vite (HostApi bridge / API client / Pinia / i18n / layouts)
│   └── src-tauri/        Legacy Tauri 2 shell (superseded by crates/desktop)
├── mobile/               Native mobile
│   ├── ios/              SwiftUI app (Model / Views / Bridge) + AiappHostBridge (C-ABI)
│   ├── android/          Jetpack Compose app (data / ui / bridge) + AiappHostBridge (JNI)
│   └── include/          C-ABI header
├── crates/aiapp-host     CLI runtime (inspect / validate / debug .aiapp packages)
└── cmd/ + moon.mod       MoonBit source code for generated apps
```

Layering rules:

- **One backend interface**: every client (web, desktop, mobile) calls the `/api/*` routes of `crates/server`.
- **Native desktop rendering**: the GPUI client (`crates/desktop`) paints its main window natively and creates no WebView there; previews and mini programs open on-demand WebView windows that are released on close.
- **Web is one codebase**: Vue 3 + Element Plus in the browser; app runtime area hosts HTML apps inside a sandboxed iframe.
- **Native mobile**: SwiftUI (iOS) / Jetpack Compose (Android) reuse the same backend interface and the same HostApi contract (storage / notification / log / platform).
- **Runtime data outside the code**: SQLite, WASM artifacts and build projects all live under `DATA_DIR` (default `./data`, git-ignored). The source tree stays read-only; deployments mount that one directory.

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

After starting the standalone edition, open **Settings → Model API** and fill in Base URL, API Key, and model name.
The Base URL is OpenAI Chat Completions compatible; leave it empty to use `https://api.openai.com/v1`.

## Dependencies

This project depends on crates from [aiapp-lib](https://github.com/wy-ent/aiapp-lib):

- `aiapp-gen` — AI generation engine
- `aiapp-build` — WASM build toolchain
- `aiapp-format` — `.aiapp` package format
- `aiapp-engine` — WASM runtime
- `aiapp-render` — rendering layer + HostApi contract (mirrored 1:1 by `bridge.ts`, iOS `WebAppBridge.swift` and Android `WebAppBridge.kt`)

## Status

The project is at the **prototype** stage; the core pipeline works end to end:

- ✅ Natural-language generation with directly runnable output
- ✅ Web and desktop clients
- ✅ Marketplace, my apps, team space
- ✅ App package format and validation
- 🚧 Mobile adaptation in progress
- 🚧 Generation quality still being improved

The current goal is to **validate that "one sentence is enough to build a usable tool" actually holds** — not to be feature-complete.

## Contributing

Issues and pull requests are welcome. Please describe the scenario you are targeting — real use cases drive this project more than feature lists.

## License

Apache-2.0. Copyright (c) 2026 成都无影网络有限公司. See `LICENSE` and `NOTICE`.
