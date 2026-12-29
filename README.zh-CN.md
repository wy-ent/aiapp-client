<p align="right">
  <a href="README.md">English</a> | <strong>中文</strong>
</p>

# aiapp

> **让 AI 替你做出能用的应用 —— 做软件、办公助理、写代码·智能 AI 都能行。**
> 桌面端原生（不是套壳浏览器），一个人也是团队。
> 仓库地址：[https://github.com/wy-ent/aiapp-client](https://github.com/wy-ent/aiapp-client)
> 新贡献者：先读 [MAINTAINING.md](MAINTAINING.md) 与 [CONTRIBUTING.md](CONTRIBUTING.md)；架构细节见 [docs/ARCHITECTURE.zh-CN.md](docs/ARCHITECTURE.zh-CN.md)。

---

## 界面预览

<img src="assets/screenshots/ai-home.png" alt="AI 页：说一句话开始">

**AI 页** · 说一句话开始，左边是项目与对话

<img src="assets/screenshots/multi-project.png" alt="多项目与子项目">

**多项目与子项目** · 一个工作区多个仓库，仓库挂成总项目下的子项目、各自独立开聊

<img src="assets/screenshots/code-mode.png" alt="CODE 模式：工作台与对话同屏">

**CODE 模式** · 文件树、编辑器、终端，对话挂在右边

<img src="assets/screenshots/ai-team.png" alt="AI 团队群聊">

**AI 团队** · 几位员工拉群协作，各自列计划

<img src="assets/screenshots/team-market.png" alt="团队市场">

**团队市场** · 组织内的应用一键安装

<img src="assets/screenshots/my-apps.png" alt="我的应用">

**我的应用** · 打开、继续改、导出备份

<img src="assets/screenshots/project-detail.png" alt="项目详情">

**项目详情** · 团队、记忆、需求、产物一页看完

<sub>截图由桌面端离屏渲染直接生成，统一用深色主题（`AIAPP_SNAPSHOT_THEME=dark AIAPP_SNAPSHOT_SCENARIO=<场景> cargo run --features snapshot -- --snapshot`），是界面的真实样子，不是画的效果图。</sub>

---

## 它是什么

aiapp 是一个 AI 智能中心，做两件事：

1. **不用懂代码，也能做出一套正经软件。** 你把需求用大白话讲出来——「做一个能下单、能查库存、能出月度报表的订单管理系统」「做一个按区域、按月份看销售额、毛利、达成率的经营报表」——它给你的不是个玩具，而是一个真能干活的东西：能填单、能算数、能查数据、能出报表，打开就能用。而且不止电脑：**同一个系统，电脑上能开，浏览器里能开，手机上也能开，安卓车机、电视盒一样能跑**，不用为每一端再做一遍。
2. **想动代码的人也有得用。** 右上角点一下 **CODE↗** 就进**代码模式**：文件树、编辑器、终端、Git 都在，对话挂在右边，边聊边改（详见下文第 3 节）。

以前这两件事要买两份工具、学两套东西。现在一个软件、一个窗口、一个对话就够了。

**谁在用**：车间主管、行政、销售、老师、个体老板、不带开发资源的团队，以及一个人顶一个团队的开发者。

---

## 为什么选它

- **快**：原生桌面界面，点下去就出来。冷启动两秒内到能打字，切对话、切页面、切主题、滚动长对话都不掉帧。
- **省**：不内嵌浏览器内核，开同一个项目，常驻内存只有 VS Code / Cursor 这类 Electron 编辑器的一半左右。
- **小**：整个客户端是一个原生程序，不是上百兆的应用大礼包；装完就一个图标，点开就用。
- **不用配**：不用装数据库、不用起服务器、不用注册登录、不用到处填密钥。填一个模型地址就能开始干活。
- **真干活**：它不是只会聊天，它会读你的文件、改你的代码、跑命令、提交 Git，改完还告诉你动了哪些文件。

---

## 功能优势

### 1. 说人话就出活，不满意接着说

- **一句话开工**：把要做的东西讲清楚就行，不用画原型、不用写文档、不用懂技术名词。下单流程、库存台账、月度报表、客户跟进、审批单、数据看板——想得到的业务系统都可以直接从一句话开始。
- **当场改**：不满意接着说——「加一个按日期筛选」「金额自动合计」「报表按区域再拆一层」「手机上按钮太小」。它当场改完给你看，不用重做。
- **成品是一个文件**：做好的东西装在一个小文件里（一般几十 KB），双击就能打开，发给同事也能打开，不用装环境、不用连网络。
- **做完有地方管**：「我的应用」里列着做过的东西，能打开、能继续改、能导出备份；也能放进「应用市场」，让别人直接用。
- **一次做好，四端都能开**：同一个系统，**桌面端**（原生窗口）、**浏览器**、**手机**（iOS / Android）都能打开，安卓车机、电视盒同样能跑；数据照样存、报表照样出，不用为每一端再做一遍。

### 2. 原生桌面端：比浏览器壳子快，也比它省

很多 AI 编辑器是「窗口里塞一个网页」，一个窗口就等于一个 Chrome 标签页：内存先吃几百兆，还没开始干活。

aiapp 的主窗口是**原生画的**（用 Rust 的 GPUI 渲染），根本不跑浏览器内核；只有真的要预览成果、开小程序时才临时开一个小窗口，关掉就把内存还回去。

| 对比 | VS Code / Cursor 这类 Electron 编辑器 | aiapp 桌面端 |
|---|---|---|
| 界面怎么画 | 窗口里面嵌一个 Chrome | 原生绘制，主窗口不跑浏览器 |
| 常驻内存 | 开个项目通常 500 MB 起 | 约为它的一半 |
| 安装体积 | 常见上百 MB 的应用包 | 一个原生程序，量级小一截 |
| 打开到能用 | 等窗口、等扩展加载 | 秒开，点了就响应 |
| 预览怎么放 | 交给浏览器 | 按需开、用完就关 |

**用起来的手感**：切换页面带过渡动效、长对话滚动不掉帧、终端多开不卡、文件树在几千个文件里点开即列。

### 3. 顺带说一句：它也支持 CODE 模式

右上角点 **CODE↗**，同一个窗口就变成代码工作台——左边文件树、中间代码编辑器、右边对话，终端、Git、远程 SSH 也都在；左上角点 **AI↗** 回到 AI 模式，两边共用同一批对话和同一份数据。懂代码的人用着顺手，不懂的人完全可以不看这个按钮。

### 4. AI 不只是会聊，它会真的动手

- **改文件、跑命令**：对话里让它改就真改，让它跑测试就真跑；命令卡住了或你点了取消，它会连子进程一起收掉，不会留下后台僵尸。
- **放手程度你自己定**：只读（只看不动）/ 询问（每次动手前问你）/ 自动编辑 / 完全访问，四档可选。默认的「询问」会先弹出确认卡，你点头才改。
- **改了什么都看得见**：输入框上方列着这一轮动过的文件，点开就是改动对比，不怕它在背后乱改。
- **能接外部工具**：在设置里配一下，就能直接把 Codex、Claude Code 这类命令行 AI 当成一名员工用，思考和执行过程会实时显示出来。
- **接上你常用的服务**：企业微信、飞书、钉钉、GitLab、GitHub、Jira，连上后在对话里按需开关，让它去查、去改、去建单。

### 5. 不是一个模型，是一支 AI 团队

- **五个人在岗**：产品经理、设计师、前端、后端、测试。想找谁聊就找谁聊，也可以拉个群让几位一起上——一个个发言、互相交办，最后组长带着结论真的动手改。
- **一个软件里管好几个模型**：同一个接口地址下可以同时开多个模型，对话里按分组切换、能调「想多久」的强度，重启后照样记得。
- **模型随便挑**：兼容 OpenAI 格式的模型都能用（阿里云百炼、腾讯云混元、公司自己部署的都行），填地址和密钥就能开工；还能拉模型列表、测一下通不通。
- **不会越聊越傻**：会统计上下文用了多少，快满了可以一键压缩；每个模型的超时、失败、限流也单独记着，谁不稳一眼看出来。

### 6. 越用越懂你，规矩也能记住

- **全局记忆**：把常说的话写一次（「我们公司报价一律含税」「回复要简短」），以后所有对话都记着。
- **项目会自己长记性**：聊出来的可复用做法（该怎么做、绝不能怎么做）会自动存进项目，下次开聊自动带上；存错了可以撤销。
- **需求和待办存项目里**：你和它都能往项目里加需求、加待办；打勾的条目随消息一起发过去，没做完的它会自己记在心上。
- **先出图，再动手**（内置规矩）：要做新界面、新模块时，它先给你一张能看能点的界面稿，问你「开始实现 / 确认需求 / 不实现」——你点头之前它不碰代码，避免白干一场。
- **做法可以复用**：内置了一批现成的「做法」（怎么写代码、怎么命名、怎么优化逻辑），敲一个 `/` 就能引用到当前这条消息里；也可以放自己的做法到 `~/.aiapp/skills/`。

### 7. 项目、文件、成品，一页看全

- **多仓库 / 子项目**：一个工作区里可以放多个仓库，某个仓库还能单独拎出来聊；侧栏分组、折叠，项目名自动上色。
- **项目详情六个页签**：团队、记忆、需求与待办、能力、文件、成品，一页看完这个项目的全部。
- **右侧面板随叫随到**：预览（内置浏览器）、终端、文件、Git 四个页签共用一列，宽度能手拖；预览还能搬进独立窗口、拖到另一个显示器。
- **消息里提到的文件点一下就开**：不用自己去文件树里翻。
- **看着舒服**：浅色 / 深色 / 深蓝 / 护眼绿 / 跟随系统五档主题，中文 / English 双语，侧栏宽度、输入框高度都能自己调。

### 8. 装在自己电脑上就能用，团队版也能管起来

- **单机版（默认）**：不注册、不登录、不联网也能开（除了调模型），应用、对话、配置全部存在自己电脑上，数据不出门。
- **团队版**：多人多组织、管理后台（用户、应用审核、提示词、单点登录、内容合规、用量统计）、组织内应用市场；**到期只读不锁死**，续费有提醒，**随时能导出**，导出的包还能导回单机版接着用。
- **部署很轻**：后端就一个二进制文件，把接口和网页都装在里面；数据库默认用 SQLite（零配置），也可以上 PostgreSQL；成品存储支持本机、腾讯云 COS、阿里云 OSS。

---

## 三步用起来

```
说  ——  把要做的东西用大白话讲出来
试  ——  当场打开，点点看合不合用
用  ——  不满意接着改，满意了导出，或者发给同事
```

就这么简单，没有第四步。

---

## 快速开始

```bash
# 1. 后端（统一接口 + 内嵌 Web 前端）→ http://localhost:8080
#    默认管理员：admin / admin123
cargo run -p aiapp-server
```

```bash
# 2. Web 客户端（Vue 3 + Vite）
cd crates/server/web/frontend
npm install
npm run dev      # 浏览器预览：http://localhost:5273
npm run build    # 产出 dist/
```

```bash
# 3. 桌面客户端（GPUI 原生主窗口，macOS / Windows / Linux）
#    主窗口由 GPUI 原生绘制；预览 / 小程序按需创建独立 WebView 窗口
cd crates/desktop
cargo run                         # 默认进入 AI 模式
cargo run -- --mode=developer     # 直接进入 CODE 模式（代码页）
cargo run -- --choose-mode        # 显示模式选择页
./scripts/package-macos.sh        # macOS：打成可拖文件的 aiapp.app
```

```bash
# 4. 移动端
# iOS：在 Xcode 建 App target，加入 mobile/ios/AiappClient 下的源码
cd mobile/android && ./gradlew :app:assembleDebug
```

Docker Compose：

```bash
docker compose up -d
```

发版（GitHub Actions 按标签触发）：

```bash
# 开发中的调试版本：同样建 Release，只是标成 Pre-release（不占 Latest）
git tag -a v0.1.0-dev -m "aiapp desktop 0.1.0-dev"
git push origin v0.1.0-dev

# 正式版：编译 macOS(arm64/x64) + Windows + Linux，并自动建 GitHub Release
git tag -a v0.1.0 -m "aiapp desktop 0.1.0"
git push origin v0.1.0
```

每个标签都会建 Release，产物直接作为 Release 附件（不套 zip）：macOS 是含 `aiapp.app` 的 dmg，Windows 是 `aiapp-windows-x64.exe`，Linux 是 `aiapp-linux-x64` 二进制 + `aiapp.desktop` + `aiapp.png`。含 `-dev` / `-alpha` / `-beta` / `-rc` 的标签发布为 Pre-release；不带后缀的版本号标签发布为正式 Release。标签必须打在包含 `.github/workflows/desktop.yml` 的提交上，否则 GitHub 找不到工作流不会跑。

CNB 仓库（`https://cnb.cool/wyent/aiapp-client`）与 GitHub 双推：在仓库根跑 `./scripts/setup-cnb-remote.sh`，它给 `origin` 挂上第二个 pushurl，之后 `git push` 会同时推 GitHub 和 CNB（模式、原理见脚本开头注释）。客户端的「设置 › 关于 › 版本与更新」也按这个双推取版本：下载源可选自动 / GitHub / CNB，自动时国内网络走 CNB、国外走 GitHub，一个源不通会换另一个。

## 环境要求

- Rust 1.75+（桌面端需要 Xcode Command Line Tools / WebView2；移动端需要 Xcode / Android Studio + SDK）
- Node.js 18+ 与 npm（Web 前端）
- [MoonBit 工具链](https://docs.moonbitlang.com)（首次运行自动安装，用于编译生成的应用）
- SQLite（默认，零配置）或 PostgreSQL（设置 `DATABASE_URL`）

---

## 技术概览

### 应用包与运行时

生成产物是自包含的单文件应用：`.aiapp` 包，内含清单 `aiapp.json` 与业务代码，体积通常几 KB 到几十 KB。应用由宿主容器承载，容器负责存储、通知等基础能力，应用本身只关心界面与逻辑；预览只在打开时运行，关闭即释放。

### 生成链路

自然语言 → 生成工程源码 → 编译（MoonBit → WASM）→ 打包成 `.aiapp` 应用包。宿主容器侧用 Rust。

### 分层约定

- **接口统一**：所有客户端（Web、桌面、移动）只调用 `crates/server` 暴露的 `/api/*`。
- **桌面原生绘制**：GPUI 客户端主窗口全部原生绘制，不创建 WebView；预览与小程序按需使用独立 WebView 窗口。
- **Web 一套代码**：Vue 3 + Element Plus；应用运行区用 iframe 沙箱承载 HTML 应用。
- **移动端原生**：SwiftUI（iOS）/ Jetpack Compose（Android）复用同一套后端接口与 HostApi 契约（storage / notification / log / platform）。
- **运行时数据外置**：SQLite、WASM 产物、构建工程全部落在 `DATA_DIR`（默认 `./data`，已忽略提交），源码树只读，部署只挂这一个目录。

### 目录结构

```
aiapp-client
├── crates/server         后端：统一 HTTP 接口 + 内嵌 Web 前端（用户端 / 管理后台）
│   └── web/frontend/     Vue 3 + Vite（HostApi 桥 / 接口客户端 / Pinia / i18n / 布局）
├── crates/desktop        桌面客户端（GPUI 原生：app / views / agent / chat / workspace / lsp / run / preview / remote / skill）
├── crates/aiapp-host     CLI 运行时（校验 / 调试 .aiapp 应用包）
├── mobile/               移动端原生
│   ├── ios/              SwiftUI 应用 + AiappHostBridge（C-ABI）
│   ├── android/          Jetpack Compose 应用 + AiappHostBridge（JNI）
│   └── include/          C-ABI 头文件
├── docs/                 架构说明（中英文）、部署、生命周期、功能实现记录（plans/）
└── cmd/ + moon.mod       生成应用的 MoonBit 源码
```

桌面端源码一个目录就是一个功能模块：`app/` 状态与动作、`views/` 各界面、`agent/` 对话循环与工具、`chat/` 会话存储、`workspace/` 文件树与 Git、`lsp/` 语言服务、`run/` 运行目标、`preview/` 预览窗口、`remote/` SSH、`skill/` 技能目录。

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

单机版启动后，在「设置 → 大模型 API」填 Base URL、API Key 和模型名即可用自己的模型生成。Base URL 兼容 OpenAI Chat Completions，留空默认 `https://api.openai.com/v1`。部署细节见 [docs/DEPLOYMENT.md](docs/DEPLOYMENT.md)。

## 依赖

本项目依赖 [aiapp-lib](https://github.com/wy-ent/aiapp-lib) 中的 crate：

- `aiapp-gen` — AI 生成引擎
- `aiapp-build` — WASM 构建工具链
- `aiapp-format` — `.aiapp` 包格式
- `aiapp-engine` — WASM 运行时
- `aiapp-render` — 渲染层 + HostApi 契约（`bridge.ts`、iOS `WebAppBridge.swift`、Android `WebAppBridge.kt` 一一对应）

## 现状

核心链路已经跑通，桌面端是主要工作面：

- ✅ 自然语言生成应用，生成结果可直接运行
- ✅ 桌面端（GPUI）与 Web 端可用：AI 模式 / CODE 模式、多终端、语言服务、Git、远程 Linux、预览
- ✅ 自定义智能体与外部 CLI（Codex、Claude Code）、AI 团队单聊 / 群聊
- ✅ 技能、连接器、项目能力沉淀、项目需求与待办、全局记忆
- ✅ 应用市场、我的应用、团队空间、管理后台
- ✅ 应用包格式与校验
- 🚧 移动端适配进行中
- 🚧 生成质量仍在持续打磨

现阶段的目标是**验证「说一句话就能做出可用工具」这件事真的成立**，而不是追求功能齐全。

## 参与贡献

欢迎提交 issue 与 pull request。请尽量描述你要解决的**真实场景**——真实用例比功能清单更能推动这个项目。

## 许可证

Apache-2.0（见 `LICENSE` 与 `NOTICE`）。Copyright (c) 2026 成都无影网络有限公司。在许可证条款范围内，你可以自由使用、修改和分发本项目代码，包括商用。
