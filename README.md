<p align="right">
  <a href="README.zh-CN.md">中文</a> | <strong>English</strong>
</p>

# aiapp-client

User-facing module of the aiapp ecosystem — one backend interface, one client codebase for every platform.

## Architecture

```
aiapp-client
├── crates/server         Backend: unified HTTP interface + embedded web market frontend
├── crates/vue            PC client (browser + desktop, one UI)
│   ├── frontend/         Vue 3 + Vite (HostApi bridge / API client / Pinia / i18n / layouts)
│   └── src-tauri/        Tauri 2 shell: one native window per app, `aiapp://` web hand-off
├── mobile/               Native mobile
│   ├── ios/              SwiftUI app (Model / Views / Bridge) + AiappHostBridge (C-ABI)
│   ├── android/          Jetpack Compose app (data / ui / bridge) + AiappHostBridge (JNI)
│   └── include/          C-ABI header
├── crates/aiapp-host     CLI runtime (inspect / validate / debug .aiapp packages)
└── cmd/ + moon.mod       MoonBit source code for generated apps
```

Layering rules:

- **One backend interface**: every client (web, desktop, mobile) calls the `/api/*` routes of `crates/server`.
- **Web is one codebase**: Vue 3 + Element Plus in the browser; desktop ships native shells
  built with Tauri 2 (Vue 3 + system WebView); app runtime area hosts HTML apps inside a sandboxed iframe with `script-src 'none'`.
  Native shells (SwiftUI / WinUI 3) are an optional fallback for deep system integration.
- **Native mobile**: SwiftUI (iOS) / Jetpack Compose (Android) reuse the same backend interface and the
  same HostApi contract (storage / notification / log / platform). App content runs in a WKWebView /
  WebView hosting the shared renderer; local `.aiapp` packages go through `aiapp-host-bridge`
  (Rust runtime, C-ABI / JNI).
- **Runtime data outside the code**: SQLite, WASM artifacts and build projects all live under `DATA_DIR`
  (default `./data`, git-ignored). The source tree stays read-only; deployments mount that one directory.

## Quick Start

```bash
# 1. Start the backend (unified interface + web market) → http://localhost:8080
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
# 3. Desktop client (Tauri 2, macOS / Windows / Linux)
cd crates/vue
npm install
npm run dev      # native window; every app opens in its own window
npm run build    # bundle (.app / .msi) — install it to register the aiapp:// scheme
```

The web market can start an installed desktop app: “Open in desktop app” fires
`aiapp://open?app=<id>&backend=<url>`, which opens (or focuses) that app's native window.
The scheme only resolves from a **bundled** client, not from `npm run dev`.

```bash
# 4. Native mobile
# iOS: create an App target in Xcode and add the sources under mobile/ios/AiappClient
#      (link libaiapp_host_bridge when running local packages offline)
# Android: open mobile/android in Android Studio (generates the Gradle wrapper on first sync)
cd mobile/android && ./gradlew :app:assembleDebug
```

The same `frontend/` can also be served statically (pure web mode); `bridge.ts` then uses the browser adapter.

### Docker Compose

```bash
docker compose up -d
```

## Prerequisites

- Rust 1.75+ (desktop needs Xcode / Visual Studio; mobile needs Xcode / Android Studio + SDK)
- [MoonBit toolchain](https://docs.moonbitlang.com) (auto-installed on first run)
- SQLite (default, zero config) or PostgreSQL (set `DATABASE_URL`)

## Configuration

| Variable | Default | Description |
|----------|---------|-------------|
| `HOST` | `0.0.0.0` | Listen address |
| `PORT` | `8080` | Listen port |
| `DATA_DIR` | `./data` | Runtime data dir (database / artifacts / build projects); point it at a mounted volume when deployed |
| `DATABASE_URL` | `sqlite://<DATA_DIR>/aiapp.db` | Database connection |
| `AUTH_SECRET` | — | JWT signing secret (required in production); also encrypts the SSO client secret |
| `PUBLIC_BASE_URL` | — | Public base URL (SSO callback, share links); required behind a reverse proxy |
| `ADMIN_PASSWORD` | `admin123` | Default admin password (change in production) |
| `STORAGE_BACKEND` | `local` | Artifact storage: `local`, `cos`, `oss` |
| `STORAGE_LOCAL_ROOT` | `<DATA_DIR>/storage` | Artifact root for the `local` backend |
| `STATIC_DIR` | `./templates` | Market template thumbnails (image path `/app/templates` in containers) |

## Dependencies

This project depends on crates from [aiapp-lib](https://github.com/wy-ent/aiapp-lib):

- `aiapp-gen` — AI generation engine
- `aiapp-build` — WASM build toolchain
- `aiapp-format` — `.aiapp` package format
- `aiapp-engine` — WASM runtime
- `aiapp-render` — rendering layer + HostApi contract (mirrored 1:1 by `bridge.ts`, iOS
  `WebAppBridge.swift` and Android `WebAppBridge.kt`)

## License

Apache-2.0
