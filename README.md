# ArkPlan

**火山方舟 Agent Plan 用量与模型工具**（Windows 托盘 GUI + CLI）

查看火山方舟 Agent Plan 的 AFP 用量（近 5 小时 / 近一周 / 近一月）、套餐到期时间，列出候选模型与抵扣系数，并一键切换当前模型。登录态通过**独立 Chrome/Edge profile + CDP** 自动获取，不需要手动复制 Cookie。

**Volcengine Ark Agent Plan usage monitor & model switcher** for Windows (tray GUI + CLI). It shows AFP usage for the 5-hour / weekly / monthly windows, the subscription expiry date, the candidate model list with credit ratios, and lets you switch the active model in one click. The login session is obtained automatically via an isolated Chrome/Edge profile and CDP — no manual cookie copying.

> 非官方项目，与火山引擎 / 字节跳动无关联。详见文末[免责声明](#免责声明与已知限制) / Unofficial project, not affiliated with Volcengine / ByteDance. See [Disclaimer](#disclaimer--known-limitations).

[中文文档](#中文文档) · [English](#english)

---

## 中文文档

### 功能特性

- **AFP 用量**：近 5 小时 / 近一周 / 近一月三档窗口，展示已用、额度、使用率、剩余量与重置倒计时；就绪后每 60 秒自动刷新，也可手动刷新。
- **套餐到期时间**：从控制台订阅页读取套餐档位与到期时间，以顶部标签展示（临近到期 / 已到期有不同配色）；提供「控制台 ↗」与「抵扣系数说明 ↗」快捷跳转按钮。
- **模型列表与抵扣系数**：展示模型名称、上下文窗口、输入模态、负载等级、当前选中状态；抵扣系数解析自官方「个人版 AFP 抵扣系数计费规则」文档，支持括号别名、音频分叉与「限时折扣」原值，本地缓存 24 小时。
- **一键切换模型**：点击模型卡片即预检并提交（无二次确认），提交前做并发一致性校验，进程内单飞 + 跨进程锁防止重复写入，提交后指数退避轮询核验直至生效或超时；失败或超时会给出「回滚到切换前模型」入口；每次切换写入本地审计日志（不含 Cookie）。
- **托盘常驻**：左键单击唤起主窗口，关闭主窗口时隐藏到托盘；右键弹出**自绘托盘菜单**（用量圆环、当前模型、模型列表、打开主界面 / 退出）；托盘图标与 tooltip 实时反映三档用量。
- **登录会话管理**：使用独立 profile 启动受控 Chrome/Edge，通过 CDP 读取 Cookie 与 CSRF；登录凭证默认用 Windows DPAPI 加密落盘（仅当前 Windows 用户可解密）；可选「退出时保留浏览器」以便下次启动直接复用；「退出登录」会清除 Cookie、关闭受控浏览器并删除 profile 与本地凭证。
- **用量告警阈值**：为三个窗口分别设置阈值百分比（0 表示不告警），超阈值时用量卡片显示红色「超阈值」标记，托盘图标对应圆环变红。
- **网络代理**：默认直连；可在设置中开启自定义代理（HTTP / SOCKS5）或留空自动使用当前 Windows 用户的系统代理。
- **其他设置**：开机自启、保存登录凭证开关、退出时保留浏览器开关、主题（跟随系统 / 浅色 / 深色）、当前模型大卡片开关。
- **CLI**：与 GUI 共用同一套核心逻辑，支持登录态管理、用量查询（表格 / JSON / 周期刷新 / 阈值退出码）、模型列表、切换、回滚、审计与自检，适合脚本与 Windows 计划任务。

### 环境要求

| 项 | 要求 |
|----|------|
| 系统 | Windows 10 1803+ / Windows 11 |
| WebView2 Runtime | Tauri 运行必需（Win11 通常已内置） |
| 浏览器 | Chrome 或 Edge（用于承载受控登录会话） |
| Rust | **MSVC toolchain**（`stable-x86_64-pc-windows-msvc`） |
| 构建工具 | Visual Studio Build Tools / VS（MSVC 链接器 + Windows SDK） |

安装 MSVC 工具链（如尚未安装）：

```powershell
rustup toolchain install stable-x86_64-pc-windows-msvc
```

### 构建与运行

```powershell
# 构建 GUI 与 CLI（release）
cargo +stable-x86_64-pc-windows-msvc build --release -p arkplan-gui -p arkplan-cli

# 运行
.\target\release\arkplan-gui.exe
.\target\release\arkplan.exe --help
```

- 请使用 **release** 版本：发布版 GUI 不弹出多余的控制台窗口；debug 构建会附带控制台，仅用于开发排查。
- 首次构建会拉取并编译 Tauri 依赖，耗时较长；之后增量构建很快。
- 仓库不含 `.cargo/config.toml`：如需国内镜像，可在本地创建 `.cargo/config.toml`（已被 `.gitignore` 忽略），例如：

```toml
[source.crates-io]
replace-with = "rsproxy-sparse"

[source.rsproxy-sparse]
registry = "sparse+https://rsproxy.cn/index/"
```

### 使用说明

#### 首次登录

1. 启动时工具会静默探测已有会话，优先级如下，成功即自动进入就绪并加载数据（不弹新窗口）：
   - 受控浏览器仍在运行（上次退出时开启了「退出时保留浏览器」，或 CLI `auth login` 后保留的实例）→ 直接复用；
   - 本地存在已保存凭证（「保存登录凭证」默认开启）→ 先进入「待校验」，通过只读探针后才进入就绪；
   - 都没有 → 显示「未连接」，点击「启动并登录」。
2. 点击右上角 **「启动并登录」**：工具在 `%LOCALAPPDATA%\ArkPlanTool\chrome-profile` 启动独立 Chrome（不影响日常浏览器）；调试端口随机分配并记录在该 profile 的 `DevToolsActivePort` 文件里。
3. 在打开的浏览器窗口中登录火山引擎（扫码 / 账号密码均由你本人完成，工具不代填、不绕过验证码）。
4. 登录后回到工具窗口点击 **「检查登录状态」**（CLI `arkplan auth login` 每 3 秒自动轮询）。
5. 状态变为 **就绪** 后自动加载用量、模型列表与套餐到期时间。

#### 登录态说明

- Cookie 默认以 Windows DPAPI 加密落盘（设置项「保存登录凭证」，默认开启）：登录成功即写入 `auth.bin`，重启后无需再开浏览器即可复用；复用前必须先通过只读探针校验。关闭该项会删除已落盘文件，此后 Cookie 只保存在进程内存中。
- 登录态本身也持久化在独立 profile 中，下次启动受控浏览器通常无需重新登录。
- 「退出时保留浏览器」（默认关闭）：开启后托盘「退出」不关闭受控浏览器，下次启动直接复用会话，代价是一个 Chrome 常驻（含本地调试端口）；关闭时「退出」会优雅关闭浏览器。无论哪种，「退出登录」都会关闭浏览器并删除 profile 与本地凭证。
- 若提示「登录已过期」，工具会自动重读 Cookie 并重试一次；CSRF 失效只刷新凭证重试，不会删除本地凭证。

#### 数据与隐私

所有本地数据都在 `%LOCALAPPDATA%\ArkPlanTool\` 下，工具**不含遥测、不会上传任何数据**，仅访问火山引擎控制台与官方文档域名：

| 文件 / 目录 | 说明 |
|-------------|------|
| `auth.bin` | DPAPI 加密的登录凭证（Cookie / CSRF / 账号 ID） |
| `chrome-profile/` | 受控浏览器的独立 profile |
| `settings.json` | 本地设置（代理、告警阈值、主题、开关项等） |
| `credits.json` | 抵扣系数文档解析缓存（24 小时） |
| `audit.jsonl` | 模型切换审计日志（时间、账号掩码、旧/新模型、RequestId，不含 Cookie） |
| `logs/` | 运行与认证日志 |

### CLI

| 命令 | 说明 | 主要参数 |
|------|------|----------|
| `arkplan auth status` | 打印登录态 / 账号 / 套餐 / 本地凭证状态 | 未就绪退出码 3 |
| `arkplan auth login` | 打开受控浏览器等待登录完成 | `--timeout 300` |
| `arkplan auth logout` | 退出登录：清除 Cookie、关闭受控浏览器、删除 profile 与本地凭证 | |
| `arkplan proxy show` / `on [地址]` / `off` | 查看 / 开启 / 关闭代理（`on` 省略地址即用系统代理） | |
| `arkplan usage` | 三档 AFP 用量 | `--window 5h\|week\|month\|all`、`--format table\|json`、`--watch 秒`、`--fail-if-usage-above "week=0.9,5h=0.8"` |
| `arkplan models` | 候选模型列表（当前模型 `[√]`，含输入/输出抵扣系数） | `--format table\|json`、`--no-credits` |
| `arkplan switch <model>` | 切换当前模型（覆盖式写入） | `--dry-run` 只预检、`--yes` 确认写入、`--wait --timeout 360` 轮询核验 |
| `arkplan rollback` | 回滚到最近一次切换前模型 | `--yes`、`--wait`、`--timeout 360` |
| `arkplan audit` | 查看本地切换审计记录 | `--limit 20` |
| `arkplan doctor` | 自检：浏览器 / CDP / 登录态 / 接口连通性（只读） | |

约定：

- **退出码**：`0` 成功；`2` 参数错误；`3` 需要登录；`4` 接口业务错误；`5` 网络 / CDP 故障；`6` 写后核验失败或超时；`7` 策略拒绝（未加 `--yes`）；`8` 用量超过阈值。
- **`switch` / `rollback` 是覆盖式写入，必须显式加 `--yes` 才会执行**；不带 `--yes` 只做预检输出。
- 进度与提示走 stderr，数据走 stdout，便于管道与重定向。
- CLI 退出不会关闭受控浏览器；回滚快照在独立进程中自动从本地审计日志恢复。
- 计划任务监控示例：`arkplan usage --format json --fail-if-usage-above "week=0.9"`，超阈值时退出码为 8。

### 项目结构

```
.
├─ Cargo.toml                 # workspace（core / gui / cli）
├─ Cargo.lock
├─ LICENSE
├─ README.md
├─ crates/
│  ├─ core/                   # arkplan-core：全部业务逻辑
│  │  └─ src/
│  │     ├─ lib.rs            # AppCore：登录态、用量、模型、订阅、切换、回滚、审计
│  │     ├─ api.rs            # 火山方舟控制台接口客户端与错误映射
│  │     ├─ auth.rs           # Cookie / CSRF 组装
│  │     ├─ authlog.rs        # 认证日志与时间工具
│  │     ├─ cdp.rs            # 受控浏览器启动 + 最小 CDP 客户端 + Cookie 读取
│  │     ├─ config.rs         # 路径 / 配置 / 审计 / 浏览器发现
│  │     ├─ cred.rs           # DPAPI 加密凭证存取
│  │     ├─ credits.rs        # 抵扣系数文档解析与缓存
│  │     ├─ error.rs          # 统一错误类型
│  │     ├─ model.rs          # 接口数据结构与 DTO
│  │     ├─ proxy.rs          # 代理配置与解析
│  │     └─ state.rs          # 登录态枚举
│  ├─ gui/                    # arkplan-gui：Tauri 2 托盘应用
│  │  ├─ src/main.rs          # 命令转发、托盘、窗口与退出流程
│  │  ├─ tauri.conf.json
│  │  ├─ capabilities/        # 权限配置
│  │  ├─ icons/               # 应用图标（PNG / ICO）
│  │  └─ ui/                  # 原生 HTML / CSS / JS（无前端构建链）
│  │     ├─ index.html
│  │     ├─ app.js
│  │     ├─ styles.css
│  │     └─ tray.html         # 自绘托盘菜单
│  └─ cli/                    # arkplan-cli：二进制名 arkplan
│     └─ src/main.rs
└─ tools/
   └─ make_icons.py           # 确定性生成应用图标（需要 Pillow）
```

业务逻辑全部在 `core`，GUI 不含任何 HTTP / 鉴权代码；CLI 复用同一 `AppCore`，不存在两套实现。

### 开发与测试

```powershell
# 单元测试（core + gui + cli）
cargo test --workspace

# 重新生成图标（需要 Python 3 + Pillow），输出与仓库内文件逐字节一致
python tools/make_icons.py --install
```

### 免责声明与已知限制

- 本项目为个人第三方工具，**与火山引擎 / 字节跳动无任何关联**，也未获其官方认可。
- 所用接口来自火山方舟控制台内部接口（非公开 OpenAPI），可能随官方前端改版而变化或失效；请遵守火山引擎服务条款，使用风险自负。
- 仅适配 `cn-beijing` 区域 + 个人版 Agent Plan（如 Medium 档位）；企业版、Coding Plan 等未适配。
- 模型切换为**覆盖式写入**（仅含 `ModelId` 与 `OutputName`，无版本号 / etag / 幂等键），多端同时操作会互相覆盖；服务端提示切换后可能需数分钟生效，请以轮询核验结论为准。工具不会自动回滚。
- Chrome 136+ 不允许对默认 profile 开启远程调试，因此必须使用独立 profile（本工具已如此实现）。
- 用量与模型列表接口无分页参数，一次性返回全量数据。

### 开源协议

[MIT](LICENSE)

---

## English

### Features

- **AFP usage**: three windows — last 5 hours / last week / last month — with used amount, quota, percentage, remaining amount and reset countdown. Auto-refreshes every 60 seconds once ready, with manual refresh as well.
- **Subscription expiry**: reads the plan tier and expiry time from the console subscription page and shows them as a header chip (different colors when expiring soon / expired), plus quick links to the console and the credits documentation.
- **Model list & credit ratios**: shows model name, context window, input modalities, load level and the active marker. Credit ratios are parsed from the official personal-edition AFP credits billing rules document, handling parenthesized aliases, audio branches and "limited-time discount" original values, cached locally for 24 hours.
- **One-click model switching**: clicking a model card runs preflight checks and submits immediately (no second confirmation). It verifies concurrent consistency before submitting, uses an in-process single-flight guard plus a cross-process lock to prevent duplicate writes, then polls with exponential backoff until effective or timed out. On failure or timeout a "roll back to previous model" entry is offered; every switch is recorded in a local audit log (no cookies).
- **Tray resident**: left-click the tray icon to show the main window; closing the main window hides it to the tray. Right-click opens a custom-drawn tray menu (usage rings, current model, model list, open main window / quit). The tray icon and tooltip reflect the three usage windows in real time.
- **Login session management**: launches a controlled Chrome/Edge with an isolated profile and reads cookies and CSRF token over CDP. Credentials are encrypted at rest with Windows DPAPI by default (decryptable only by the current Windows user). Optional "keep browser on quit" lets the next launch reuse the session directly. "Log out" clears cookies, closes the controlled browser and deletes both the profile and local credentials.
- **Usage alert thresholds**: set a percentage threshold for each window (0 disables alerts). Windows above threshold show a red "over threshold" badge on the card and turn the matching tray ring red.
- **Network proxy**: direct connection by default. You can enable a custom HTTP / SOCKS5 proxy in settings, or leave the address empty to use the current Windows user's system proxy.
- **Other settings**: launch at startup, save credentials toggle, keep browser on quit toggle, theme (system / light / dark), current-model hero card toggle.
- **CLI**: shares the same core logic as the GUI. Supports session management, usage queries (table / JSON / watch / threshold exit code), model list, switch, rollback, audit and doctor — suitable for scripts and Windows Task Scheduler.

### Requirements

| Item | Requirement |
|------|-------------|
| OS | Windows 10 1803+ / Windows 11 |
| WebView2 Runtime | Required by Tauri (usually preinstalled on Windows 11) |
| Browser | Chrome or Edge (hosts the controlled login session) |
| Rust | **MSVC toolchain** (`stable-x86_64-pc-windows-msvc`) |
| Build tools | Visual Studio Build Tools / VS (MSVC linker + Windows SDK) |

Install the MSVC toolchain if missing:

```powershell
rustup toolchain install stable-x86_64-pc-windows-msvc
```

### Build & Run

```powershell
# Build GUI and CLI (release)
cargo +stable-x86_64-pc-windows-msvc build --release -p arkplan-gui -p arkplan-cli

# Run
.\target\release\arkplan-gui.exe
.\target\release\arkplan.exe --help
```

- Use the **release** build: the release GUI does not open an extra console window; debug builds attach a console for development only.
- The first build compiles all Tauri dependencies and takes a while; incremental builds are fast afterwards.
- The repository does not include `.cargo/config.toml`. For a faster mirror, create one locally (it is gitignored), e.g.:

```toml
[source.crates-io]
replace-with = "rsproxy-sparse"

[source.rsproxy-sparse]
registry = "sparse+https://rsproxy.cn/index/"
```

### Usage

#### First-time login

1. On startup the tool silently probes existing sessions in this priority order and enters the ready state automatically when one succeeds (no new window):
   - a controlled browser is still running (kept alive on quit, or left by CLI `auth login`) → reused directly;
   - stored credentials exist locally ("save credentials" is on by default) → enters "unverified" first and only becomes ready after passing a read-only probe;
   - otherwise → shows "not connected"; click "Start & login".
2. Click **"Start & login"** in the top-right corner: the tool launches an isolated Chrome under `%LOCALAPPDATA%\ArkPlanTool\chrome-profile` (your daily browser is untouched). The debugging port is assigned randomly and recorded in the profile's `DevToolsActivePort` file.
3. Sign in to Volcengine in the opened browser window (QR code / password are completed by you; the tool never fills forms or bypasses captchas).
4. Return to the tool and click **"Check login"** (CLI `arkplan auth login` polls every 3 seconds automatically).
5. Once the status becomes **ready**, usage, model list and subscription expiry are loaded automatically.

#### Session notes

- Cookies are encrypted with Windows DPAPI by default ("save credentials" setting, on by default): they are written to `auth.bin` on successful login and reused after restart without opening the browser; reuse always requires passing a read-only probe first. Disabling the setting deletes the stored file and keeps cookies in process memory only.
- The session also lives in the isolated browser profile, so restarting the controlled browser usually needs no new login.
- "Keep browser on quit" (off by default): when enabled, quitting from the tray leaves the controlled browser running so the next launch reuses the session; the trade-off is a resident Chrome with a local debugging port. When disabled, quitting gracefully closes the browser. In either case, "Log out" closes the browser and deletes the profile and local credentials.
- If "session expired" appears, the tool re-reads cookies and retries once; a CSRF failure only refreshes credentials and retries, and never deletes stored credentials.

#### Data & privacy

All local data lives under `%LOCALAPPDATA%\ArkPlanTool\`. The tool has **no telemetry and uploads nothing**; it only accesses Volcengine console and documentation domains:

| File / directory | Purpose |
|------------------|---------|
| `auth.bin` | DPAPI-encrypted credentials (cookie / CSRF / account ID) |
| `chrome-profile/` | Isolated profile of the controlled browser |
| `settings.json` | Local settings (proxy, alert thresholds, theme, toggles, etc.) |
| `credits.json` | Parsed credit-ratio cache (24 hours) |
| `audit.jsonl` | Model switch audit log (time, masked account, old/new model, RequestId; no cookies) |
| `logs/` | Runtime and auth logs |

### CLI

| Command | Description | Key options |
|---------|-------------|-------------|
| `arkplan auth status` | Print session / account / plan / stored credential status | exit code 3 when not ready |
| `arkplan auth login` | Open the controlled browser and wait for login | `--timeout 300` |
| `arkplan auth logout` | Clear cookies, close the controlled browser, delete profile and local credentials | |
| `arkplan proxy show` / `on [url]` / `off` | Show / enable / disable proxy (`on` without url uses system proxy) | |
| `arkplan usage` | Three-window AFP usage | `--window 5h\|week\|month\|all`, `--format table\|json`, `--watch secs`, `--fail-if-usage-above "week=0.9,5h=0.8"` |
| `arkplan models` | Candidate models (active model marked `[√]`, with input/output credit ratios) | `--format table\|json`, `--no-credits` |
| `arkplan switch <model>` | Switch the active model (overwrite write) | `--dry-run` preflight only, `--yes` confirm write, `--wait --timeout 360` poll until effective |
| `arkplan rollback` | Roll back to the model before the latest switch | `--yes`, `--wait`, `--timeout 360` |
| `arkplan audit` | Show local switch audit records | `--limit 20` |
| `arkplan doctor` | Self-check: browser / CDP / session / API reachability (read-only) | |

Conventions:

- **Exit codes**: `0` success; `2` invalid arguments; `3` login required; `4` API business error; `5` network / CDP failure; `6` post-write verification failed or timed out; `7` policy refusal (missing `--yes`); `8` usage above threshold.
- **`switch` / `rollback` are overwrite writes and require an explicit `--yes`**; without it they only print a preflight result.
- Progress and hints go to stderr; data goes to stdout, so piping and redirection work.
- Exiting the CLI does not close the controlled browser; the rollback snapshot is restored automatically from the local audit log in a separate process.
- Task Scheduler example: `arkplan usage --format json --fail-if-usage-above "week=0.9"` exits with code 8 when a threshold is exceeded.

### Project Structure

```
.
├─ Cargo.toml                 # workspace (core / gui / cli)
├─ Cargo.lock
├─ LICENSE
├─ README.md
├─ crates/
│  ├─ core/                   # arkplan-core: all business logic
│  │  └─ src/
│  │     ├─ lib.rs            # AppCore: session, usage, models, subscription, switch, rollback, audit
│  │     ├─ api.rs            # Volcengine console API client and error mapping
│  │     ├─ auth.rs           # Cookie / CSRF assembly
│  │     ├─ authlog.rs        # Auth logging and time helpers
│  │     ├─ cdp.rs            # Controlled browser launcher + minimal CDP client + cookie reader
│  │     ├─ config.rs         # Paths / config / audit / browser discovery
│  │     ├─ cred.rs           # DPAPI-encrypted credential storage
│  │     ├─ credits.rs        # Credit-ratio document parser and cache
│  │     ├─ error.rs          # Unified error type
│  │     ├─ model.rs          # API data structures and DTOs
│  │     ├─ proxy.rs          # Proxy config and resolution
│  │     └─ state.rs          # Session state enum
│  ├─ gui/                    # arkplan-gui: Tauri 2 tray app
│  │  ├─ src/main.rs          # Command forwarding, tray, window and quit flow
│  │  ├─ tauri.conf.json
│  │  ├─ capabilities/        # Permission configs
│  │  ├─ icons/               # App icons (PNG / ICO)
│  │  └─ ui/                  # Plain HTML / CSS / JS (no frontend build chain)
│  │     ├─ index.html
│  │     ├─ app.js
│  │     ├─ styles.css
│  │     └─ tray.html         # Custom-drawn tray menu
│  └─ cli/                    # arkplan-cli: binary name arkplan
│     └─ src/main.rs
└─ tools/
   └─ make_icons.py           # Deterministic app icon generator (requires Pillow)
```

All business logic lives in `core`; the GUI contains no HTTP or auth code, and the CLI reuses the same `AppCore` — there is no second implementation.

### Development & Testing

```powershell
# Unit tests (core + gui + cli)
cargo test --workspace

# Regenerate icons (requires Python 3 + Pillow); output is byte-identical to the files in the repo
python tools/make_icons.py --install
```

### Disclaimer & Known Limitations

- This is an unofficial third-party tool, **not affiliated with or endorsed by Volcengine / ByteDance**.
- It uses internal console APIs (not a public OpenAPI), which may change or break when the official frontend is updated. Use at your own risk and comply with the Volcengine Terms of Service.
- Only `cn-beijing` region and personal-edition Agent Plan (e.g. Medium tier) are supported; enterprise editions and Coding Plan are not adapted.
- Model switching is an **overwrite write** (only `ModelId` and `OutputName`, no version / etag / idempotency key); concurrent actions from multiple clients overwrite each other. Changes may take minutes to take effect on the server side; rely on the polling verification result. The tool never rolls back automatically.
- Chrome 136+ does not allow remote debugging on the default profile, so an isolated profile is required (already implemented).
- The usage and model list APIs have no pagination and return everything at once.

### License

[MIT](LICENSE)
