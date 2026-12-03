# 维护说明 / Maintainer Guide

> 适用：`aiapp-client` 维护者。目标：10 分钟内跑起服务、改完前端、验证生成链路。

## 1. 这个仓是什么

开源客户端与服务端：Web 界面、HTTP API、桌面壳（Tauri）、移动端桥接骨架。

单机版可本地运行，数据落在本地 SQLite。团队协作、托管生成与订阅管理属于订阅版能力，不在本仓实现。

## 2. 环境

- Rust 1.75+
- Node.js 18+ 与 npm
- 桌面端：Xcode Command Line Tools（macOS）或 WebView2（Windows）
- 移动端：Android SDK / Xcode（当前只有桥接骨架）

## 3. 本地开发

后端（默认 8080）：

```bash
PORT=8081 DATA_DIR=./data cargo run -p aiapp-server
```

前端热更新：

```bash
cd crates/vue/frontend
npm ci
npm run dev
```

前端产物（由后端直接提供）：

```bash
cd crates/vue/frontend
npm run build
```

桌面端：

```bash
cd crates/vue
npm ci
npm run tauri dev
```

## 4. 目录职责

| 目录 | 职责 |
|---|---|
| `crates/server` | HTTP API、认证、应用/市场/任务、静态前端 |
| `crates/aiapp-host` | 宿主桥接 |
| `crates/vue/frontend` | Vue 3 前端 |
| `crates/vue/src-tauri` | Tauri 桌面壳 |
| `mobile/` | Android / iOS 桥接骨架 |

## 5. 关键环境变量

| 变量 | 说明 |
|---|---|
| `PORT` | 监听端口，默认 `8080` |
| `DATA_DIR` | SQLite、存储、构建产物目录 |
| `AIAPP_BACKEND` | `mock`（本地开发）/ `pro`（订阅模式） |
| `AIAPP_PRO_URL` | 订阅服务地址，由订阅版提供 |
| `AIAPP_LICENSE` | 授权 token |
| `AIAPP_LICENSE_PUBKEY` | 验签公钥（hex） |
| `AIAPP_ENFORCE_LICENSE` | `true` 时无有效授权拒绝生成 |
| `AIAPP_SINGLE_USER` | `true` 时单机免登录，自动使用本地管理员 |
| `ADMIN_PASSWORD` | 管理员密码；默认 `admin123` 只用于开发 |
| `AUTH_SECRET` | JWT 密钥；生产必须设置 |

## 6. 生成链路

- 单机版在「设置 → 大模型 API」填 Base URL / API Key / Model，直接用用户自己的模型生成。
- `AIAPP_BACKEND=mock`：本地开发模式，返回内置模板，单机可跑通界面。
- `AIAPP_BACKEND=pro`：订阅模式，把请求转发到 `AIAPP_PRO_URL`，由订阅服务完成生成。
- `experience: true` 的请求走订阅服务的生成接口，返回单文件 HTML。
- 生成是异步任务：提交后轮询 `/api/jobs`，完成后在 `/api/my-apps` 查看。

## 7. 测试

```bash
cargo test --workspace
cd crates/vue/frontend && npm run build
```

手动冒烟顺序：

1. 打开首页，登录。
2. 提交一句话生成，等任务完成。
3. 打开生成的应用，做一次增删改。
4. 刷新页面，确认数据还在。
5. 导出或分享，确认产物可打开。

## 8. 发布

```bash
cargo build --release -p aiapp-server
cd crates/vue/frontend && npm ci && npm run build
```

- 服务端镜像：见 `Dockerfile` 与 `docker-compose.yml`。
- 桌面端：`cd crates/vue && npm run tauri build`。
- 发布前确认 `crates/vue/frontend/dist` 是最新构建，后端会直接提供它。

## 9. 许可证审计

```bash
cargo deny check licenses
python3 scripts/check-licenses.py
```

发版前刷新清单：`python3 scripts/check-licenses.py --markdown THIRD-PARTY-LICENSES.md`。

## 10. 不要提交

- `data/`、`target/`、`node_modules/`、`dist/`
- `.env`、模型 key、授权私钥
- 本地生成的数据库和构建产物

## 11. 常见问题

- 生成报“无法连接生成服务”：检查 `AIAPP_PRO_URL` 与网络；单机开发改用 `AIAPP_BACKEND=mock`。
- 首页 404 或样式丢失：先跑前端 `npm run build`，确认 `dist` 存在。
- 登录后立刻掉线：设置固定的 `AUTH_SECRET`，不要用默认值。
- 私有化客户绕过授权：设置 `AIAPP_ENFORCE_LICENSE=true` 并配置公钥。

## 12. 提交约定

`feat:` / `fix:` / `docs:` / `chore:` / `refactor:` 开头，一句话说清做了什么。

---

# English

> For `aiapp-client` maintainers. Goal: run the service, change the frontend, and verify generation within 10 minutes.

## 1. What this repo is

The open-source client and server: web UI, HTTP API, desktop shell (Tauri), and mobile bridge scaffolding.

The standalone edition runs locally and stores data in local SQLite. Team collaboration, hosted generation, and subscription management are subscription-edition features and are not implemented in this repo.

## 2. Requirements

- Rust 1.75+
- Node.js 18+ with npm
- Desktop: Xcode Command Line Tools (macOS) or WebView2 (Windows)
- Mobile: Android SDK / Xcode (bridge scaffolding only today)

## 3. Local development

Backend (default 8080):

```bash
PORT=8081 DATA_DIR=./data cargo run -p aiapp-server
```

Frontend with HMR:

```bash
cd crates/vue/frontend
npm ci
npm run dev
```

Frontend build (served by the backend):

```bash
cd crates/vue/frontend
npm run build
```

Desktop:

```bash
cd crates/vue
npm ci
npm run tauri dev
```

## 4. Directory map

| Path | Responsibility |
|---|---|
| `crates/server` | HTTP API, auth, apps/market/jobs, static frontend |
| `crates/aiapp-host` | Host bridge |
| `crates/vue/frontend` | Vue 3 frontend |
| `crates/vue/src-tauri` | Tauri desktop shell |
| `mobile/` | Android / iOS bridge scaffolding |

## 5. Key environment variables

| Variable | Meaning |
|---|---|
| `PORT` | Listen port, default `8080` |
| `DATA_DIR` | SQLite, storage, build artifacts |
| `AIAPP_BACKEND` | `mock` (local dev) / `pro` (subscription mode) |
| `AIAPP_PRO_URL` | Subscription service URL, provided by the subscription edition |
| `AIAPP_LICENSE` | License token |
| `AIAPP_LICENSE_PUBKEY` | Verification key (hex) |
| `AIAPP_ENFORCE_LICENSE` | `true` rejects generation without a valid license |
| `AIAPP_SINGLE_USER` | `true` runs requests as the local admin without login |
| `ADMIN_PASSWORD` | Admin password; default `admin123` is dev-only |
| `AUTH_SECRET` | JWT secret; set it in production |

## 6. Generation path

- In the standalone edition, fill Base URL / API Key / Model under **Settings → Model API** to generate with your own model.
- `AIAPP_BACKEND=mock`: local dev mode with built-in templates; the standalone edition runs fully offline.
- `AIAPP_BACKEND=pro`: subscription mode; forwards to `AIAPP_PRO_URL`, where generation happens.
- `experience: true` uses the subscription generation endpoint and returns a single-file HTML app.
- Generation is async: poll `/api/jobs`, then read `/api/my-apps`.

## 7. Testing

```bash
cargo test --workspace
cd crates/vue/frontend && npm run build
```

Manual smoke:

1. Open the home page and sign in.
2. Submit a one-line request and wait for the job.
3. Open the generated app and do one create/update/delete.
4. Refresh and confirm the data persists.
5. Export or share and confirm the artifact opens.

## 8. Release

```bash
cargo build --release -p aiapp-server
cd crates/vue/frontend && npm ci && npm run build
```

- Server image: see `Dockerfile` and `docker-compose.yml`.
- Desktop: `cd crates/vue && npm run tauri build`.
- Make sure `crates/vue/frontend/dist` is fresh; the backend serves it directly.

## 9. License gate

```bash
cargo deny check licenses
python3 scripts/check-licenses.py
```

Refresh the inventory before a release: `python3 scripts/check-licenses.py --markdown THIRD-PARTY-LICENSES.md`.

## 10. Never commit

- `data/`, `target/`, `node_modules/`, `dist/`
- `.env`, model keys, signing keys
- Local databases or build artifacts

## 11. Troubleshooting

- "Cannot reach generation service": check `AIAPP_PRO_URL` and the network; for standalone development use `AIAPP_BACKEND=mock`.
- 404 or missing styles: run the frontend `npm run build` and confirm `dist` exists.
- Sessions drop immediately: set a stable `AUTH_SECRET`; do not keep the default.
- Private deployments bypass licensing: set `AIAPP_ENFORCE_LICENSE=true` and configure the public key.

## 12. Commit style

Start with `feat:`, `fix:`, `docs:`, `chore:`, or `refactor:` and state the change in one line.
