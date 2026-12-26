# ArkPlan（火山方舟 Agent Plan 用量与模型工具）— P0 GUI

Windows 桌面工具：查看 Agent Plan 的 AFP 用量、列出可选模型、一键切换当前模型。
登录态通过**独立的 Chrome/Edge profile + CDP** 自动获取，不需要手动复制 Cookie。

本目录包含 GUI（`crates/gui`）与 CLI（`crates/cli`，二进制名 `arkplan`），二者复用同一 `arkplan-core`。

---

## 1. 环境要求

| 项 | 要求 | 本机状态 |
|----|------|----------|
| 系统 | Windows 10 1803+ / Windows 11 | ✅ |
| WebView2 Runtime | Tauri 运行必需 | ✅ 157.0.4341.46（系统级） |
| Chrome 或 Edge | 用于承载登录会话 | ✅ `C:\Program Files\Google\Chrome\Application\chrome.exe` |
| Rust | **MSVC toolchain**（Tauri 必需） | 已安装 `stable-x86_64-pc-windows-msvc`；默认工具链是 GNU，构建时需显式指定 |
| Visual Studio | MSVC 链接器 + Windows SDK | ✅ VS 2022 Professional（VC Tools） |

如果换机器且没有 MSVC 工具链：

```powershell
rustup toolchain install stable-x86_64-pc-windows-msvc --profile minimal
```

---

## 2. 启动

```powershell
cd <工程根>
cargo +stable-x86_64-pc-windows-msvc run --release -p arkplan-gui
```

首次构建会拉取并编译 Tauri 依赖，耗时较长；之后增量启动很快。构建完成后也可以直接运行：

```powershell
.\target\release\arkplan-gui.exe
```

请使用 **release** 版本：`main.rs` 中的
`#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]`
让发布版不弹出多余的控制台窗口；debug 构建会带一个控制台窗口，仅用于开发排查。

---

## 3. 首次登录流程

1. 启动时工具会**静默探测**已有会话，优先级如下，成功即自动进入就绪并加载数据（不弹新窗口）：
   - 受控浏览器仍在运行（例如上次退出时开启了**「退出时保留浏览器」**，或 CLI `auth login` 后保留的实例）→ 直接复用；
   - 本地存在已保存凭证（**「保存登录凭证」**默认开启，登录成功即自动 DPAPI 加密落盘）→ 无需浏览器，先进入「待校验」，通过只读探针后才进入就绪，不会直接宣称就绪；
   - 都没有 → 显示「未连接」，点「启动并登录」。
2. 点击右上角 **「启动并登录」**。
   - 工具会在 `%LOCALAPPDATA%\ArkPlanTool\chrome-profile` 启动一个独立 Chrome（不影响你日常浏览器的窗口与登录态）。
   - 调试端口由 `--remote-debugging-port=0` 随机分配，端口号记录在该 profile 的 `DevToolsActivePort` 文件里。
3. 在打开的浏览器窗口中登录火山引擎（扫码/账号密码均由你本人完成，工具不代填、不绕过验证码）。
4. 登录后回到工具窗口，点击 **「检查登录状态」**（CLI `arkplan auth login` 每 3 秒自动轮询，最多 10 分钟）。
5. 状态变为 **就绪** 后会自动加载用量与模型列表。

登录态说明：
- Cookie 默认会 DPAPI 加密落盘（设置项**「保存登录凭证」**，默认开启）：登录成功即写入 `auth.bin`，重启后无需再开浏览器即可复用；复用前必须先通过只读探针校验。关闭该项会删除已落盘文件，此后 Cookie 只保存在工具进程内存中。密文仅当前 Windows 用户可解密。
- 登录态本身持久化在上面那个独立 profile 里，下次启动浏览器通常无需重新登录。
- **「退出时保留浏览器」**（默认关闭）：开启后托盘「退出」不关闭受控浏览器，下次启动直接复用会话；代价是一个 Chrome 常驻（含本地调试端口）。关闭时「退出」会优雅关闭浏览器。无论哪种，「退出登录」都会关闭浏览器并删除 profile 与本地凭证。
- 若提示「登录已过期」，工具会自动重读 Cookie 并重试一次；仍失败会在界面提示重新登录。CSRF 失效只刷新凭证重试，**不会删除本地凭证**。

---

## 4. 功能

### 4.1 AFP 用量

- 三档窗口：**近 5 小时 / 近一周 / 近一月**。
  - 官方没有日额度限制、接口字段 `AFPDaily` 无实际数据，因此不再展示「今日」，也不提供 `day` 窗口。
- 展示：已用 / 额度、使用率、剩余量、重置时间与倒计时；含奖励额度时会显示「含奖励/赠送额度」标记。
- 就绪后每 **60 秒**自动刷新，也可手动点「刷新用量」。
- 数据来源：`POST /api/top/ark/cn-beijing/2024-01-01/GetAgentPlanAFPUsage`，body `{}`。

### 4.2 模型列表

- 展示名称、当前选中标记、描述、上下文窗口、输入模态、负载等级、是否支持深度思考。
- 数据来源：`POST .../ListAgentPlanLatestModel`，body `{"Edition":"personal","BizInfo":"<套餐档位>"}`；
  `BizInfo` 由 AFP 接口返回的 `PlanType` 自动填充，不写死。
- **AFP 抵扣系数**（个人版口径）：官方接口不返回系数，工具从
  `agent-plan-personal-afp-credits-billing-rules` 文档解析「输入/输出抵扣系数」，按模型名归一化匹配后显示在卡片上；
  支持含音频分叉（如 `0.25/2.5(音)`）、括号别名、`即将下线` 状态后缀与「限时折扣」原值。
  - 缓存 24 小时（`%LOCALAPPDATA%\ArkPlanTool\credits.json`），用 ETag/表格哈希做变更检测；
    抓取失败时退回旧缓存并在「当前模型」提示后标注数据时间（`系数 MM-dd HH:mm（缓存）`），不阻塞登录与切换。
  - `auto` 显示「按实际调度模型计费」；文档未收录的模型显示「未收录」，不猜测数值。

### 4.3 切换模型（带门禁）

流程：点击模型卡片 → 预检（并发一致性校验、进程内单飞 + 跨进程锁）→ **直接提交切换**（不做二次确认）→ 指数退避轮询核验（5→10→20→30 秒），最长 6 分钟 → 给出「已生效 / 未生效」结论。只有预检或提交失败时才弹错误提示。

**风险说明（请务必阅读）**

- 切换是**覆盖式写入**：请求只包含 `ModelId` 与 `OutputName`，没有版本号、etag 或幂等键。多端同时操作会互相覆盖；工具已在提交前做一致性校验（预检后当前模型变了就拒绝提交），但不能完全替代人工核对。
- 服务端提示切换后 **3–5 分钟**才生效；实测 `Enabled` 标记通常在提交后**数秒内**翻转（以轮询核验为准）。提交成功不代表推理侧已生效，请留意核验结论。
- 该写接口（`ApplyAgentPlanLatestModel`）已于 2026-11-13 通过本工具完成 **4 次真实切换**（auto ↔ doubao-seed-evolving、auto ↔ doubao-seed-2-1-pro），全部提交成功且核验生效（见审计日志）。
- 工具不会自动回滚；失败或超时会展示**当前真实模型**并给出「回滚到切换前模型」按钮，由你确认后执行。
- 每次提交都会写入审计日志：`%LOCALAPPDATA%\ArkPlanTool\audit.jsonl`（不含 Cookie，只含时间、账号掩码、旧/新模型、RequestId）。

### 4.4 托盘常驻

- 启动后任务栏托盘显示应用图标（已在 Win11 注册为「在任务栏显示」）；**左键**单击唤起主窗口。
- **点 × 不会退出应用**，而是隐藏到托盘（首次隐藏会弹系统通知提醒）；后台仍保持 60 秒自动刷新。
- 托盘**右键**菜单：
  - 「显示主窗口」/「退出」（退出 = 彻底关闭应用与数据刷新；默认同时优雅关闭受控浏览器，开启「退出时保留浏览器」后则保留给下次启动复用）。
  - **「切换模型」子菜单**：登录就绪后自动加载 15 个候选模型，当前模型带勾选标记；点击任意其他模型**直接执行切换**（与主窗口共用同一预检、单飞/跨进程锁与一致性校验），失败时才在菜单内提示。
- 托盘图标 tooltip 实时显示三档用量百分比（5 小时 / 周 / 月）。
- 主界面用量区与托盘菜单一致，只有 **5 小时 / 周 / 月** 三档：官方没有日额度限制，`AFPDaily` 无实际数据，已从全部界面与 CLI 移除。
- 当前模型行右侧的负载指示为 3 根递增高度的竖条，按低/中/高点亮不同数量，不显示文字。
- 若模型列表变化（极少发生），托盘图标会整体重建一次，位置可能回到默认排列。

### 4.5 用量告警

- 顶栏「告警阈值」按钮：为近 5 小时 / 近一周 / 近一月 三个窗口分别设置阈值百分比（0 = 不告警），持久化到 `%LOCALAPPDATA%\ArkPlanTool\settings.json`。
- 任一窗口用量 ≥ 阈值时：弹 **Windows 系统通知** + 界面顶部红色横幅（窗口隐藏在托盘也能收到）；同一窗口回落到阈值以下后再次越过会重新提醒。
- 告警回落（阈值修改或用量自然回落）后横幅自动清除；60 秒自动刷新持续重判。
- CLI 计划任务模式：`arkplan usage --json --fail-if-usage-above "week=0.9,5h=0.8"` —— 任一窗口超阈值时**退出码 8**，stdout 只含数据，可配合 Windows 计划任务做无人值守监控与告警联动。

### 4.6 网络代理

- 默认**直连**：工具不读系统代理，也不自动使用 `HTTP_PROXY` 等环境变量代理，必须在设置里显式开启。
- 设置菜单 → **「网络代理」**：打开开关后填写代理地址（`127.0.0.1:7890`、`http://host:port`、`socks5://host:port`）；
  **留空则自动使用当前 Windows 用户的系统代理**（Internet 选项 → 连接 → 局域网设置）。
- 菜单右侧实时显示状态：`关` / `系统` / `开` / `未生效`；弹窗底部显示实际生效地址及来源。
- 保存后立即重建 HTTP 客户端，无需重启；登录、用量、模型、抵扣系数四类请求统一走该代理。
- CLI：`arkplan proxy show`、`arkplan proxy on [地址]`（省略地址即用系统代理）、`arkplan proxy off`。
- 地址校验：必须包含端口，否则保存时报错并保持原配置。

---

## 5. 目录结构

```
arkplan/
├─ Cargo.toml                 # workspace
├─ crates/
│  ├─ core/                   # arkplan-core：全部业务逻辑
│  │  └─ src/
│  │     ├─ lib.rs            # AppCore：登录态、用量、模型、切换、回滚、审计
│  │     ├─ cdp.rs            # 启动浏览器 + 最小 CDP 客户端 + Cookie 读取
│  │     ├─ auth.rs           # Cookie/CSRF 组装
│  │     ├─ api.rs            # Ark TOP 统一客户端与错误映射
│  │     ├─ model.rs          # 接口数据结构与 DTO
│  │     ├─ config.rs         # 路径/配置/审计/浏览器发现
│  │     ├─ state.rs          # 登录态枚举
│  │     └─ error.rs          # 统一错误
│  └─ gui/                    # arkplan-gui：Tauri 2 壳
│     ├─ src/main.rs          # 10 个命令，只做转发
│     ├─ tauri.conf.json
│     └─ ui/                  # 原生 HTML/CSS/JS（无前端构建链）
└─ README.md
```

业务逻辑全部在 `core`，GUI 不含任何 HTTP/鉴权代码；CLI（`crates/cli`，二进制名 `arkplan`）复用同一 `AppCore`，不出现两套实现。

---

## 5.5 CLI

```powershell
# 构建
cargo +stable-x86_64-pc-windows-msvc build --release -p arkplan-cli
# 二进制：target\release\arkplan.exe
```

| 命令 | 说明 | 主要参数 |
|------|------|----------|
| `arkplan auth status` | 打印登录态/账号/套餐/CDP 端口 | 未就绪退出码 3 |
| `arkplan auth login` | 打开受控浏览器等待登录 | `--timeout 300` |
| `arkplan proxy` | 代理配置查询与开关 | `show` / `on [地址]` / `off` |
| `arkplan usage` | 三档 AFP 用量表格 | `--window 5h\|week\|month\|all`、`--format table\|json`、`--watch 秒` |
| `arkplan models` | 候选模型列表（当前模型 `[√]`，含输入/输出抵扣系数） | `--format table\|json`、`--no-credits`（不抓取系数） |
| `arkplan switch <model>` | 切换模型（覆盖式写入） | `--dry-run`（只预检）、`--yes`（确认写入）、`--wait --timeout 360`（轮询核验） |
| `arkplan rollback` | 回滚到最近一次切换前模型 | `--yes`、`--wait` |
| `arkplan audit` | 本地切换审计记录 | `--limit 20` |
| `arkplan doctor` | 自检：浏览器/CDP/登录态/接口（只读） | |

约定（与设计文档 7.3 一致）：

- 退出码：0 成功；2 参数错误（如传入已移除的 `day` 窗口）；3 需要登录；4 接口业务错误；5 网络/CDP 故障；6 写后核验失败或超时；7 策略拒绝（未加 `--yes`）。
- **switch / rollback 是覆盖式写入，必须显式 `--yes` 才会执行**；不带 `--yes` 只做预检输出（只读）。
- 进度/提示走 stderr，数据走 stdout，管道与 `--json` 重定向可用。
- CLI 退出不会关闭受控浏览器；回滚快照在独立进程中自动从本地审计日志恢复。

---

## 6. 本次交付的验证状态

已验证（真实接口、真实数据）：

- 登录态：独立 profile 启动 Chrome，CDP 读取 Cookie/CSRF 成功，界面显示「就绪」、账号掩码与套餐档位。
- 用量面板：三档窗口（5 小时 / 周 / 月）均返回并渲染；手动刷新可更新时间；Grid 在默认与最小窗口尺寸下不溢出。
- 模型列表：接口返回 15 条，界面渲染 15 张卡片，仅当前模型标记「当前」。
- 切换写路径：2026-11-13 通过本工具完成 4 次真实切换（含 auto ↔ 候选模型往返），全部 accepted 且核验生效；`ModelId` 与 `OutputName` 版本号不同的成对提交也被验证（doubao-seed-evolving）。
- 切换流程：点击即预检并提交（无二次确认）；预检后当前模型被并发修改会拒绝提交；提交失败会回查并展示当前真实模型（代码路径 + 单测）。
- DPI 缩放：125% / 150% / 200% 三档实测（Chromium `--force-device-scale-factor`，与真实高 DPI 屏同一渲染路径），均无横向溢出、中文渲染正常、用量卡片自适应列数。

未验证（按安全约束刻意未执行）：

- 「回滚到切换前模型」按钮未通过本工具产生过审计记录（写接口本身已验证；用户反馈已另行实测回滚）。

---

## 7. 已知限制

- 仅验证 `cn-beijing` + 个人版 Medium；企业版、Coding Plan 的接口不同，未适配。
- Chrome 136+ 不允许对**默认 profile** 开启远程调试，因此必须使用独立 profile（本工具已如此实现）。若检测到已有实例占用该 profile 且非本工具启动，会提示等待端口文件超时。
- 用量与模型列表接口无分页参数，一次性返回全量。
- 接口属于控制台内部接口，非公开 OpenAPI，可能随前端改版变化。

---

## 8. 技术债 / 待办（本轮不做）

- `ArkClient::new` / `AppCore::new` 仍使用 `expect` 初始化 HTTP 客户端，未全链路改为 `Result`（TLS 初始化失败时只能写 `logs/startup.log` 后退出）。
- `probe` / `call` 中「CSRF 刷新后重试、会话无效复核」的策略仍有两份实现，未来新增错误码时需要同步修改；计划抽出单一重试函数。
- `ArkClient` 与 CDP 客户端没有 trait 抽象，鉴权/切换路径难以用 mock 做单测；计划引入 trait 注入后再补端到端单测。
