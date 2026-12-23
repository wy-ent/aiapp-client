<p align="right">
  <a href="README.md">English</a> | <strong>中文</strong>
</p>

# aiapp

> 新贡献者先读 [MAINTAINING.md](MAINTAINING.md) 和 [CONTRIBUTING.md](CONTRIBUTING.md)。

> **跨平台AI应用平台客户端.说一句话，生成一个能用的应用。**
> 仓库地址：[https://github.com/wy-ent/aiapp-client](https://github.com/wy-ent/aiapp-client)

aiapp 是一个用自然语言生成应用的工具。

你用一句话描述想要的东西——「一个记录客户跟进情况的表格」「一个按周统计不良率的看板」——它直接生成一个能打开、能用的应用，不需要写代码，也不需要配置服务器。

生成出来的应用不是一段代码片段，而是一个完整可运行的包：双击能打开，能存数据，能分享给同事。

它面向的不是程序员，是**工作里需要小工具但没有开发资源的人**：车间主管、行政、销售、老师、个体经营者。

---

## 解决什么问题

大多数人的日常工作里，总有一些「用 Excel 勉强能凑合、但很难受」的重复劳动：

- 每周手动汇总各班组的数据，复制粘贴到半夜
- 客户信息散在微信、Excel、笔记本里，人一走就断
- 想做个登记表，找 IT 排期要等三个月

这类需求太小，定制开发报价不划算；又太具体，现成软件套不上。aiapp 要做的就是把这个空白填上——**说一句话，五分钟后就能用上**。

---

## 能做什么

**生成** — 用中文描述需求，直接得到可运行的应用；生成后可以继续对话修改（「加一个按日期筛选」「金额改成自动合计」）；生成的应用是一个独立文件，可以导出、备份、发给别人。

**运行** — 同一份应用可以在浏览器、macOS / Windows 桌面客户端、安卓 / iOS、鸿蒙设备上打开。车机与电视盒在安卓系统上直接运行；非安卓系统由后期自绘引擎支持。一次生成，多处运行。

**换设备接着用** — 电脑上填到一半的表，手机打开还是那一行；做好的日报看板，一键推到会议室大屏。进度、数据与位置一起迁移，是把会话搬过去，不是重新开一遍。

**管理** — 我的应用（查看、运行、修改、导出）、应用市场（浏览别人分享的应用）、团队空间（组织内共享）。

---

## 怎么用

```
用一句话描述需求
      ↓
生成应用（自动编写界面与逻辑）
      ↓
直接在客户端里打开试用
      ↓
不满意就继续说，满意就保存
      ↓
需要的话导出成独立应用，或者分享给同事
```

对使用者来说只有三步：**说、试、用**。

---

## 快速开始

```bash
# 1. 后端（统一接口 + Web 市场）→ http://localhost:8080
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
# 3. 桌面客户端（GPUI 原生主窗口，macOS / Windows / Linux）
#    主窗口全部由 GPUI 原生绘制；预览/小程序按需使用独立 WebView 窗口
cd crates/desktop
cargo run                         # 首次启动直接进入普通模式
cargo run -- --mode=developer     # 直接进入开发者模式
cargo run -- --choose-mode        # 显示 V0 模式选择页
```

> 旧版 Vue + Tauri 桌面壳位于 `crates/vue/src-tauri`，已不再作为默认桌面客户端；`crates/vue/frontend` 仍用于浏览器版与市场/后台页面。`./dev.sh desktop` 现在启动的是 GPUI 桌面端。

```bash
# 4. 移动端
# iOS：在 Xcode 建 App target，加入 mobile/ios/AiappClient 下的源码
cd mobile/android && ./gradlew :app:assembleDebug
```

Docker Compose：

```bash
docker compose up -d
```

## 环境要求

- Rust 1.75+（桌面端需要 Xcode / Visual Studio；移动端需要 Xcode / Android Studio + SDK）
- [MoonBit 工具链](https://docs.moonbitlang.com)（首次运行自动安装）
- SQLite（默认，零配置）或 PostgreSQL（设置 `DATABASE_URL`）

---

## 技术概览

### 应用包

生成产物是一个自包含的单文件应用（`.aiapp` 包，内含清单 `aiapp.json` 与业务代码）。体积通常在几 KB 到几十 KB，不依赖外部 CDN、不需要后端接口就能跑。

### 运行方式

应用由宿主容器承载：GPUI 桌面端主窗口用原生 GPUI 绘制，预览/小程序按需启动独立 WebView 窗口；移动端用原生 WebView，浏览器直接打开。容器负责提供存储、通知等基础能力，应用本身只关心界面和逻辑。

### 生成链路

自然语言 → 生成工程源码 → 编译 → 打包成应用包。核心开发语言是 MoonBit，宿主容器侧用 Rust。

### 目录结构

```
aiapp-client
├── crates/server         后端：统一 HTTP 接口 + 内嵌 Web 市场前端
├── crates/desktop        桌面客户端（GPUI 原生主窗口：普通模式 / 开发者模式，按需 WebView 预览窗）
├── crates/vue            Web 客户端与旧版桌面壳
│   ├── frontend/         Vue 3 + Vite（HostApi 桥 / 接口客户端 / Pinia / i18n / 布局）
│   └── src-tauri/        旧版 Tauri 2 壳（已由 crates/desktop 取代）
├── mobile/               移动端原生
│   ├── ios/              SwiftUI 应用（Model / Views / Bridge）+ AiappHostBridge（C-ABI）
│   ├── android/          Jetpack Compose 应用（data / ui / bridge）+ AiappHostBridge（JNI）
│   └── include/          C-ABI 头文件
├── crates/aiapp-host     CLI 运行时（校验 / 调试 .aiapp 应用包）
└── cmd/ + moon.mod       生成应用的 MoonBit 源码
```

分层约定：

- **接口统一**：所有客户端（Web、桌面、移动）只调用 `crates/server` 暴露的 `/api/*`。
- **桌面原生绘制**：GPUI 客户端（`crates/desktop`）主窗口全部原生绘制，不创建 WebView；预览与小程序按需使用独立 WebView 窗口，关闭即释放。
- **Web 一套代码**：浏览器用 Vue 3 + Element Plus；应用运行区用 iframe 沙箱承载 HTML 应用。
- **移动端原生**：SwiftUI / Jetpack Compose 复用同一套后端接口与 HostApi 契约。
- **运行时数据外置**：SQLite、WASM 产物、构建工程全部落在 `DATA_DIR`（默认 `./data`，已忽略提交）。

---

## 配置

| 变量 | 默认值 | 说明 |
|---|---|---|
| `HOST` | `0.0.0.0` | 监听地址 |
| `PORT` | `8080` | 监听端口 |
| `DATA_DIR` | `./data` | 运行时数据目录（数据库 / 产物 / 构建工程） |
| `DATABASE_URL` | `sqlite://<DATA_DIR>/aiapp.db` | 数据库连接 |
| `AUTH_SECRET` | — | JWT 签名密钥（生产必须配置） |
| `PUBLIC_BASE_URL` | — | 对外基础地址（SSO 回调、分享链接） |
| `ADMIN_PASSWORD` | `admin123` | 默认管理员密码（生产请修改） |
| `STORAGE_BACKEND` | `local` | 产物存储：`local` / `cos` / `oss` |
| `STORAGE_LOCAL_ROOT` | `<DATA_DIR>/storage` | `local` 后端的产物根目录 |
| `AIAPP_LICENSE` | — | 授权 token（也可放 `DATA_DIR/license.txt`） |
| `AIAPP_LICENSE_PUBKEY` | — | 校验授权用的 Ed25519 公钥 |
| `AIAPP_ENFORCE_LICENSE` | `false` | 设为 `true` 时，生成需要有效授权 |
| `AIAPP_SINGLE_USER` | `false` | 单机免登录：设为 `true` 时自动以本地管理员进入 |

单机版启动后，在「设置 → 大模型 API」填写 Base URL、API Key 和模型名即可用自己的模型生成。
Base URL 兼容 OpenAI Chat Completions，留空默认 `https://api.openai.com/v1`。

## 依赖

本项目依赖 [aiapp-lib](https://github.com/wy-ent/aiapp-lib) 中的 crate：

- `aiapp-gen` — AI 生成引擎
- `aiapp-build` — WASM 构建工具链
- `aiapp-format` — `.aiapp` 包格式
- `aiapp-engine` — WASM 运行时
- `aiapp-render` — 渲染层 + HostApi 契约（`bridge.ts`、iOS `WebAppBridge.swift`、Android `WebAppBridge.kt` 一一对应）

## 现状

项目处于**原型阶段**，核心链路已经跑通：

- ✅ 自然语言生成应用，生成结果可直接运行
- ✅ Web / 桌面客户端可用
- ✅ 应用市场、我的应用、团队空间
- ✅ 应用包格式与校验
- 🚧 移动端适配进行中
- 🚧 生成质量仍在持续打磨

现阶段的目标是**验证「说一句话就能做出可用工具」这件事是否成立**，而不是追求功能齐全。

## 参与贡献

欢迎提交 issue 与 pull request。请尽量描述你要解决的**真实场景**——真实用例比功能清单更能推动这个项目。

## 许可证

Apache-2.0（见 `LICENSE` 与 `NOTICE`）。Copyright (c) 2026 成都无影网络有限公司。在许可证条款范围内，你可以自由使用、修改和分发本项目代码，包括商用。
