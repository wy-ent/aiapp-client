<p align="right">
  <strong>中文</strong> | <a href="README.md">English</a>
</p>

# aiapp-client

aiapp 生态的用户端模块 — 一个后端统一接口，一套客户端多端打包。

## 架构

```
aiapp-client
├── crates/server         后端：统一 HTTP 接口 + 内嵌 Web 市场前端
├── crates/vue            PC 客户端（浏览器 + 桌面，同一套 UI）
│   ├── frontend/         Vue 3 + Vite（HostApi 桥 / 接口客户端 / Pinia / i18n / 布局）
│   └── src-tauri/        Tauri 2 壳：每个应用一个独立原生窗口，`aiapp://` 供 Web 唤起
├── mobile/               移动端原生
│   ├── ios/              SwiftUI 应用（Model / Views / Bridge）+ AiappHostBridge（C-ABI）
│   ├── android/          Jetpack Compose 应用（data / ui / bridge）+ AiappHostBridge（JNI）
│   └── include/          C-ABI 头文件
├── crates/aiapp-host     CLI 运行时（校验 / 调试 .aiapp 应用包）
└── cmd/ + moon.mod       生成应用的 MoonBit 源码
```

分层约定：

- **后端统一接口**：所有客户端（Web、桌面、移动）只调用 `crates/server` 暴露的 `/api/*`。
- **桌面复用 Web 前端**：Tauri 2 壳（Vue 3 + 系统 WebView）覆盖 macOS / Windows；应用运行区用 `iframe sandbox` 承载 HTML 应用，
  CSP 对应用内容 `script-src 'none'`。原生壳（SwiftUI / WinUI）仅在深度系统集成需求下作为备选。
- **移动端原生**：SwiftUI（iOS）/ Jetpack Compose（Android），复用同一个后端接口与 HostApi 契约
  （storage / notification / log / platform）；应用内容由 WKWebView / WebView 承载同一份渲染器，
  需要离线运行本地 `.aiapp` 包时走 `aiapp-host-bridge`（Rust 运行时，C-ABI / JNI）。
- **运行时数据外置**：SQLite、WASM 产物、构建工程全部落在 `DATA_DIR`（默认 `./data`，已 gitignore），
  代码目录只读；部署时挂载这一个目录即可。

## 快速启动

```bash
# 1. 启动后端（统一接口 + Web 市场）→ http://localhost:8080
#    默认管理员：admin / admin123
cargo run -p aiapp-server
```

```bash
# 2. Web 客户端（Vue 3 + Vite）
cd crates/vue/frontend
npm install
npm run dev      # 浏览器预览：http://localhost:5273
npm run build    # 产出 dist/
```

```bash
# 3. 桌面客户端（Tauri 2，macOS / Windows / Linux）
cd crates/vue
npm install
npm run dev      # 原生窗口；每个应用单独一个窗口
npm run build    # 打包（.app / .msi）—— 安装后才会注册 aiapp:// 协议
```

Web 市场可以直接唤起已安装的桌面端：「在桌面端打开」会跳转
`aiapp://open?app=<id>&backend=<url>`，由桌面端打开（或聚焦）该应用的独立窗口。
该协议只在**打包后**的客户端生效，`npm run dev` 不注册。

```bash
# 4. 移动端原生
# iOS：Xcode 新建 App 工程，把 mobile/ios/AiappClient 下的源码加入 target
#      （离线运行本地包时再链接 libaiapp_host_bridge）
# Android：Android Studio 打开 mobile/android（首次自动生成 Gradle wrapper）
cd mobile/android && ./gradlew :app:assembleDebug
```

同一份 `frontend/` 也可以直接被静态托管（纯 Web 模式），此时 `bridge.ts` 自动走浏览器适配器。

### Docker Compose

```bash
docker compose up -d
```

## 前置依赖

- Rust 1.75+（桌面端需 Xcode / Visual Studio；移动端需 Xcode / Android Studio + SDK）
- [MoonBit 工具链](https://docs.moonbitlang.com)（首次运行自动安装）
- SQLite（默认，零配置）或 PostgreSQL（设置 `DATABASE_URL`）

## 环境配置

| 变量 | 默认值 | 说明 |
|------|--------|------|
| `HOST` | `0.0.0.0` | 监听地址 |
| `PORT` | `8080` | 监听端口 |
| `DATA_DIR` | `./data` | 运行时数据目录（数据库 / 产物 / 构建工程），部署时指向挂载卷 |
| `DATABASE_URL` | `sqlite://<DATA_DIR>/aiapp.db` | 数据库连接 |
| `AUTH_SECRET` | — | JWT 签名密钥（生产环境必填）；同时用于加密企业登录的 client secret |
| `PUBLIC_BASE_URL` | — | 对外访问地址（SSO 回调、分享链接），经过反向代理时必填 |
| `ADMIN_PASSWORD` | `admin123` | 默认管理员密码（生产环境请修改） |
| `STORAGE_BACKEND` | `local` | 产物存储后端：`local`、`cos`、`oss` |
| `STORAGE_LOCAL_ROOT` | `<DATA_DIR>/storage` | `local` 后端的产物根目录 |
| `STATIC_DIR` | `./templates` | 市场模板缩略图目录（容器内 `/app/templates`） |

## 依赖

本仓库依赖 [aiapp-lib](https://github.com/wy-ent/aiapp-lib) 中的 crate：

- `aiapp-gen` — AI 生成引擎
- `aiapp-build` — WASM 构建工具
- `aiapp-format` — `.aiapp` 包格式定义
- `aiapp-engine` — WASM 运行时
- `aiapp-render` — 渲染层与 HostApi 契约（PC/Web `bridge.ts`、iOS `WebAppBridge.swift`、
  Android `WebAppBridge.kt` 均与之 1:1 对齐）

## License

Apache-2.0
