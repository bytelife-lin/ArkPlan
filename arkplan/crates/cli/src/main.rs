use arkplan_core::error::CoreError;
use arkplan_core::model::LatestModel;
use arkplan_core::AppCore;
use clap::{Parser, Subcommand};
use std::time::{Duration, Instant};

/// 退出码约定（与设计文档 7.3 一致）
const EXIT_OK: i32 = 0;
/// 命令行参数错误（与 clap 的用法错误一致）
const EXIT_USAGE: i32 = 2;
const EXIT_AUTH: i32 = 3;
const EXIT_API: i32 = 4;
const EXIT_NET: i32 = 5;
const EXIT_VERIFY: i32 = 6;
const EXIT_POLICY: i32 = 7;
/// 预留：用量超阈值（fail_if_usage_above 命中）
const EXIT_OVER_THRESHOLD: i32 = 8;

#[derive(Parser)]
#[command(
    name = "arkplan",
    version,
    about = "火山方舟 Agent Plan 用量与模型工具（CLI）",
    after_help = "提示：写操作（switch/rollback）均为覆盖式写入，必须加 --yes 显式确认。"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// 登录态管理
    Auth {
        #[command(subcommand)]
        action: AuthCmd,
    },
    /// 代理设置（默认直连；开启且留空地址时使用当前 Windows 用户系统代理）
    Proxy {
        #[command(subcommand)]
        action: ProxyCmd,
    },
    /// 查询 AFP 用量（近5小时/近一周/近一月）
    Usage {
        /// 窗口过滤：5h | week | month | all
        #[arg(long, default_value = "all")]
        window: String,
        /// 输出格式：table | json
        #[arg(long, default_value = "table")]
        format: String,
        /// 周期刷新（秒）；不指定则只输出一次，Ctrl+C 退出
        #[arg(long)]
        watch: Option<u64>,
        /// 阈值判断：如 "week=0.9,5h=0.8"；任一窗口比例 ≥ 阈值时退出码 8。
        /// 适用于计划任务监控（JSON 落文件 + 退出码判断）。
        #[arg(long)]
        fail_if_usage_above: Option<String>,
    },
    /// 列出候选模型与当前生效模型
    Models {
        /// 输出格式：table | json
        #[arg(long, default_value = "table")]
        format: String,
        /// 不抓取文档抵扣系数（离线/加速）
        #[arg(long)]
        no_credits: bool,
    },
    /// 切换当前模型（覆盖式写入，需 --yes）
    Switch {
        /// 目标模型：ModelId / OutputName / ModelName 任一
        model: String,
        /// 显式确认执行写入；不带则只做预检并拒绝执行
        #[arg(long)]
        yes: bool,
        /// 只输出预检结果，不提交
        #[arg(long)]
        dry_run: bool,
        /// 提交后轮询核验直到生效/超时
        #[arg(long)]
        wait: bool,
        /// 核验超时（秒），默认 360
        #[arg(long, default_value_t = 360)]
        timeout: u64,
    },
    /// 回滚到最近一次切换前的模型（覆盖式写入，需 --yes）
    Rollback {
        /// 显式确认执行写入
        #[arg(long)]
        yes: bool,
        /// 提交后轮询核验直到生效/超时
        #[arg(long)]
        wait: bool,
        /// 核验超时（秒），默认 360
        #[arg(long, default_value_t = 360)]
        timeout: u64,
    },
    /// 查看本地切换审计记录（最近 N 条）
    Audit {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// 自检：浏览器 / CDP / 登录态 / 接口连通性（只读）
    Doctor,
}

#[derive(Subcommand)]
enum AuthCmd {
    /// 打印当前登录态（未就绪时退出码 3）
    Status,
    /// 打开受控浏览器等待登录完成
    Login {
        /// 最长等待秒数
        #[arg(long, default_value_t = 300)]
        timeout: u64,
    },
    /// 退出登录：清除 Cookie、关闭受控浏览器、删除独立 profile 与本地凭证
    Logout,
}

#[derive(Subcommand)]
enum ProxyCmd {
    /// 查看代理配置与实际生效地址
    Show,
    /// 开启代理并设置地址（留空则使用系统代理）
    On {
        /// 例如 127.0.0.1:7890、http://host:port、socks5://host:port；留空用系统代理
        url: Option<String>,
    },
    /// 关闭代理（直连）
    Off,
}

#[tokio::main]
async fn main() {
    #[cfg(windows)]
    force_utf8_console();
    let cli = Cli::parse();
    let code = run(cli).await;
    // std::process::exit 不运行析构：受控浏览器不会被 CLI 退出连带关闭
    std::process::exit(code);
}

#[cfg(windows)]
fn force_utf8_console() {
    // 中文输出：控制台代码页切到 UTF-8
    unsafe {
        windows_sys::Win32::System::Console::SetConsoleOutputCP(65001);
        windows_sys::Win32::System::Console::SetConsoleCP(65001);
    }
}

fn err_exit(e: &CoreError) -> i32 {
    if e.is_auth() {
        return EXIT_AUTH;
    }
    match e {
        CoreError::Network(_) | CoreError::Browser(_) | CoreError::BrowserNotFound => EXIT_NET,
        _ => EXIT_API,
    }
}

/// 复用已有会话进入就绪；失败打印引导并返回退出码
async fn ensure_ready(core: &mut AppCore) -> Result<(), i32> {
    let s = core.startup_probe().await;
    if s.status == "ready" {
        return Ok(());
    }
    eprintln!("未就绪：{}（请先运行 arkplan auth login）", s.message);
    Err(EXIT_AUTH)
}

async fn run(cli: Cli) -> i32 {
    match cli.cmd {
        Cmd::Auth { action } => match action {
            AuthCmd::Status => cmd_auth_status().await,
            AuthCmd::Login { timeout } => cmd_auth_login(timeout).await,
            AuthCmd::Logout => cmd_auth_logout().await,
        },
        Cmd::Proxy { action } => cmd_proxy(action),
        Cmd::Usage { window, format, watch, fail_if_usage_above } => {
            cmd_usage(&window, &format, watch, fail_if_usage_above.as_deref()).await
        }
        Cmd::Models { format, no_credits } => cmd_models(&format, no_credits).await,
        Cmd::Switch { model, yes, dry_run, wait, timeout } => {
            cmd_switch(&model, yes, dry_run, wait, timeout).await
        }
        Cmd::Rollback { yes, wait, timeout } => cmd_rollback(yes, wait, timeout).await,
        Cmd::Audit { limit } => cmd_audit(limit),
        Cmd::Doctor => cmd_doctor().await,
    }
}

fn cmd_proxy(action: ProxyCmd) -> i32 {
    let cfg = arkplan_core::config::Config::load();
    let result: Result<(), arkplan_core::error::CoreError> = match action {
        ProxyCmd::Show => Ok(()),
        ProxyCmd::On { url } => cfg
            .set_proxy_settings(&arkplan_core::proxy::ProxySettings {
                enabled: true,
                url: url.unwrap_or_default().trim().to_string(),
            }),
        ProxyCmd::Off => cfg.set_proxy_settings(&arkplan_core::proxy::ProxySettings {
            enabled: false,
            url: cfg.proxy_settings().url,
        }),
    };
    if let Err(e) = result {
        eprintln!("保存代理设置失败: {e}");
        return EXIT_USAGE;
    }
    let st = arkplan_core::proxy::resolve(&cfg);
    println!("状态: {}", if st.enabled { "开启" } else { "关闭（直连）" });
    println!("地址: {}", if st.url.is_empty() { "（未填写）" } else { &st.url });
    println!(
        "生效: {}",
        st.effective.clone().unwrap_or_else(|| "直连".into())
    );
    println!("来源: {}", st.source);
    println!("说明: {}", st.message);
    EXIT_OK
}

async fn cmd_auth_status() -> i32 {
    // 只读：不做网络探针，避免诊断命令本身触发降级
    let core = AppCore::new();
    let s = core.view();
    let stored = core.has_stored_auth();
    let persist = core.persist_auth_enabled();
    println!(
        "状态: {}\n账号: {}\n套餐: {}\nregion: {}\n本地凭证: {}\n最近一次降级: {}",
        s.status,
        s.account,
        s.plan_type.as_deref().unwrap_or("-"),
        s.region,
        if persist {
            if stored { "已保存（持久化已开启）" } else { "无（持久化已开启）" }
        } else if stored {
            "存在旧文件，但持久化未开启（不会复用）"
        } else {
            "无（持久化关闭）"
        },
        core.last_degrade().unwrap_or_else(|| "无".into())
    );
    if s.status == "unverified" {
        println!("[i] 本地凭证尚未通过只读探针校验，请运行 `arkplan doctor` 完成校验。");
    }
    if s.status == "ready" {
        EXIT_OK
    } else {
        EXIT_AUTH
    }
}

async fn cmd_auth_login(timeout: u64) -> i32 {
    let mut core = AppCore::new();
    eprintln!("正在启动受控浏览器并打开控制台…");
    let s = match core.start_login().await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("启动失败: {e}");
            return err_exit(&e);
        }
    };
    eprintln!("{}", s.message);

    let start = Instant::now();
    loop {
        tokio::time::sleep(Duration::from_secs(3)).await;
        let s = core.check_login().await;
        if s.status == "ready" {
            // 保留受控浏览器继续运行：本进程退出后，后续 usage/models 通过端口文件复用会话
            core.keep_browser_alive();
            println!("登录成功：账号 {} · 套餐 {}", s.account, s.plan_type.unwrap_or_default());
            return EXIT_OK;
        }
        if start.elapsed().as_secs() >= timeout {
            // 用户可能仍在浏览器中登录：同样保留浏览器，完成登录后直接运行 usage/models 即可复用
            core.keep_browser_alive();
            eprintln!("等待登录超时（{} 秒）。浏览器已保留，请在完成登录后运行 arkplan usage。", timeout);
            return EXIT_AUTH;
        }
    }
}

async fn cmd_auth_logout() -> i32 {
    let mut core = AppCore::new();
    let s = core.logout().await;
    println!("{}（状态：{}）", s.message, s.status);
    EXIT_OK
}

async fn cmd_usage(window: &str, format: &str, watch: Option<u64>, fail_above: Option<&str>) -> i32 {
    // 日额度已移除：官方没有日额度限制，AFPDaily 接口无实际数据
    if window == "day" {
        eprintln!("不支持 day 窗口：官方没有日额度限制（可选 5h|week|month|all）");
        return EXIT_USAGE;
    }
    if !["5h", "week", "month", "all"].contains(&window) {
        eprintln!("参数错误：未知窗口 {window}（可选 5h|week|month|all）");
        return EXIT_USAGE;
    }

    // 解析阈值：week=0.9,5h=0.8
    let mut thresholds: Vec<(String, f64)> = Vec::new();
    if let Some(spec) = fail_above {
        for part in spec.split(',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let Some((k, v)) = part.split_once('=') else {
                eprintln!("阈值格式无效: {part}（应为 key=比例，如 week=0.9）");
                return EXIT_USAGE;
            };
            let key = k.trim();
            if !["5h", "week", "month"].contains(&key) {
                eprintln!("参数错误：不支持的阈值窗口 {key}（可选 5h|week|month）");
                return EXIT_USAGE;
            }
            match v.trim().parse::<f64>() {
                Ok(f) if (0.0..=1.0).contains(&f) => thresholds.push((key.to_string(), f)),
                _ => {
                    eprintln!("阈值比例无效: {part}（应在 0–1 之间）");
                    return EXIT_USAGE;
                }
            }
        }
        if thresholds.is_empty() {
            eprintln!("阈值列表为空（--fail-if-usage-above 需要至少一个 key=比例）");
            return EXIT_USAGE;
        }
    }

    let mut core = AppCore::new();
    if let Err(c) = ensure_ready(&mut core).await {
        return c;
    }
    loop {
        let view = match core.usage().await {
            Ok(v) => v,
            Err(e) => {
                eprintln!("查询失败: {e}");
                return err_exit(&e);
            }
        };
        let windows: Vec<_> = view
            .windows
            .iter()
            .filter(|w| window == "all" || w.key == window)
            .cloned()
            .collect();
        if windows.is_empty() {
            eprintln!("窗口过滤无效: {window}（可选 5h|week|month|all）");
            return EXIT_USAGE;
        }
        if format == "json" {
            let obj = serde_json::json!({
                "plan_type": view.plan_type,
                "account": view.account,
                "region": view.region,
                "has_reward": view.has_reward,
                "alerts": view.alerts,
                "windows": windows,
            });
            println!("{}", serde_json::to_string_pretty(&obj).unwrap_or_default());
        } else {
            println!(
                "Agent Plan {} · 账号 {} · {}",
                view.plan_type, view.account, view.region
            );
            println!();
            println!("{:<10}{:>22}  {:>8}  {}", "窗口", "已用 / 配额", "使用率", "重置时间");
            for w in &windows {
                println!(
                    "{:<10}{:>22}  {:>8}  {}",
                    w.label,
                    format!("{}/{}", fmt_num(w.used), fmt_num(w.quota)),
                    fmt_percent(w.ratio),
                    fmt_reset(w.reset_at),
                );
            }
        }
        // 阈值判断：命中即按约定输出 stderr 提示并返回 8（watch 模式下阈值判断只在有 spec 时进行）
        if !thresholds.is_empty() {
            let mut hit: Vec<String> = Vec::new();
            for (k, t) in &thresholds {
                if let Some(w) = view.windows.iter().find(|w| &w.key == k) {
                    if w.ratio >= *t {
                        hit.push(format!("{}（{:.1}% ≥ {:.0}%）", w.label, w.ratio * 100.0, t * 100.0));
                    }
                }
            }
            if !hit.is_empty() {
                eprintln!("用量超阈值: {}", hit.join("; "));
                return EXIT_OVER_THRESHOLD;
            }
            if watch.is_none() {
                eprintln!("未超阈值。");
            }
        }
        match watch {
            Some(sec) if sec > 0 => {
                tokio::time::sleep(Duration::from_secs(sec)).await;
            }
            _ => return EXIT_OK,
        }
    }
}

async fn cmd_models(format: &str, no_credits: bool) -> i32 {
    let mut core = AppCore::new();
    if let Err(c) = ensure_ready(&mut core).await {
        return c;
    }
    let fetched = if no_credits {
        core.models_basic().await
    } else {
        core.models().await
    };
    let models = match fetched {
        Ok(m) => m,
        Err(e) => {
            eprintln!("查询失败: {e}");
            return err_exit(&e);
        }
    };
    if format == "json" {
        println!("{}", serde_json::to_string_pretty(&models).unwrap_or_default());
        return EXIT_OK;
    }
    println!(
        "{:<6}{:<28}{:<40}{:<10}{:<10}{:<14}{}",
        "当前", "模型名", "ModelId", "上下文", "负载", "输入系数", "输出系数"
    );
    for m in &models {
        let ctx = m
            .model_capability
            .as_ref()
            .map(|c| {
                if c.context_window >= 1_000_000 {
                    format!("{}M", c.context_window / 1_000_000)
                } else {
                    format!("{}K", c.context_window / 1000)
                }
            })
            .unwrap_or_else(|| "-".into());
        let load = m
            .load
            .as_ref()
            .map(|l| format!("L{}", l.level))
            .unwrap_or_else(|| "-".into());
        let name = if m.display_name.is_empty() {
            if m.model_name.is_empty() {
                &m.output_name
            } else {
                &m.model_name
            }
        } else {
            &m.display_name
        };
        println!(
            "{:<6}{:<28}{:<40}{:<10}{:<10}{:<14}{}",
            if m.enabled { "[√]" } else { "[ ]" },
            name,
            m.model_id,
            ctx,
            load,
            credit_cell(m, true),
            credit_cell(m, false),
        );
    }
    EXIT_OK
}

/// 系数单元格：有系数显示数值（含音频分叉），否则显示「未收录 / 按实际调度模型计费」等说明。
fn credit_cell(m: &LatestModel, input: bool) -> String {
    if let Some(c) = &m.credit {
        let p = if input { &c.input } else { &c.output };
        return match p.audio {
            Some(a) => format!("{}/{}(音频)", p.base, a),
            None => format!("{}", p.base),
        };
    }
    m.credit_note.clone().unwrap_or_else(|| "-".into())
}

async fn cmd_switch(model: &str, yes: bool, dry_run: bool, wait: bool, timeout: u64) -> i32 {
    let mut core = AppCore::new();
    if let Err(c) = ensure_ready(&mut core).await {
        return c;
    }
    // 1) 预检（只读）：展示当前 → 目标与风险
    let pf = match core.preflight(model).await {
        Ok(p) => p,
        Err(e) => {
            eprintln!("预检失败: {e}");
            return err_exit(&e);
        }
    };
    eprintln!(
        "[预检] {}({}) → {}({})",
        pf.current.as_ref().map(|c| c.name.as_str()).unwrap_or("未知"),
        pf.current.as_ref().map(|c| c.model_id.as_str()).unwrap_or("-"),
        pf.target.name,
        pf.target.model_id
    );
    for w in &pf.warnings {
        eprintln!("  ⚠ {w}");
    }
    if dry_run {
        eprintln!("[dry-run] 未提交任何写入。");
        core.release_switch();
        return EXIT_OK;
    }
    // 2) 策略门禁：必须 --yes
    if !yes {
        eprintln!("已拒绝执行：切换为覆盖式写入。确认无误后请加 --yes 重新执行。");
        core.release_switch();
        return EXIT_POLICY;
    }
    // 3) 提交
    let out = match core.apply(model).await {
        Ok(o) => o,
        Err(e) => {
            eprintln!("提交失败: {e}");
            return err_exit(&e);
        }
    };
    eprintln!(
        "已提交：{} → {}（RequestId: {}）",
        out.from.as_ref().map(|f| f.name.as_str()).unwrap_or("未知"),
        out.to.name,
        out.request_id.as_deref().unwrap_or("-")
    );
    if !wait {
        eprintln!("未加 --wait，不等待生效。可用 arkplan models 查看实际状态。");
        return EXIT_OK;
    }
    // 4) 轮询核验
    verify_loop(&mut core, timeout).await
}

async fn cmd_rollback(yes: bool, wait: bool, timeout: u64) -> i32 {
    let mut core = AppCore::new();
    if let Err(c) = ensure_ready(&mut core).await {
        return c;
    }
    if !yes {
        eprintln!("已拒绝执行：回滚同样是覆盖式写入，请加 --yes 显式确认。");
        return EXIT_POLICY;
    }
    let out = match core.rollback().await {
        Ok(o) => o,
        Err(e) => {
            eprintln!("回滚失败: {e}");
            return err_exit(&e);
        }
    };
    eprintln!(
        "回滚已提交：{} → {}（RequestId: {}）",
        out.from.as_ref().map(|f| f.name.as_str()).unwrap_or("未知"),
        out.to.name,
        out.request_id.as_deref().unwrap_or("-")
    );
    if !wait {
        return EXIT_OK;
    }
    verify_loop(&mut core, timeout).await
}

async fn verify_loop(core: &mut AppCore, timeout: u64) -> i32 {
    let start = Instant::now();
    let mut wait_secs = 5u64;
    loop {
        tokio::time::sleep(Duration::from_secs(wait_secs)).await;
        // 指数退避（5→10→20→30），降低核验期间的接口压力与限流风险
        wait_secs = (wait_secs * 2).min(30);
        match core.verify().await {
            Ok(v) => match v.state.as_str() {
                "effective" => {
                    eprintln!(
                        "已生效：当前模型 {}（耗时 {} 秒）",
                        v.current.map(|c| c.name).unwrap_or_default(),
                        v.elapsed_secs
                    );
                    return EXIT_OK;
                }
                "not_effective" => {
                    eprintln!(
                        "超过 {} 秒未检测到生效。当前实际模型: {}。可用 arkplan rollback --yes 回滚。",
                        timeout,
                        v.current.map(|c| c.name).unwrap_or_else(|| "未知".into())
                    );
                    return EXIT_VERIFY;
                }
                _ => {
                    eprintln!(
                        "等待生效中（已 {} 秒）… 当前: {}",
                        v.elapsed_secs,
                        v.current.map(|c| c.name).unwrap_or_else(|| "未知".into())
                    );
                }
            },
            Err(e) => {
                eprintln!("核验出错: {e}");
                return err_exit(&e);
            }
        }
        if start.elapsed().as_secs() >= timeout {
            eprintln!("核验超时（{timeout} 秒）。");
            return EXIT_VERIFY;
        }
    }
}

fn cmd_audit(limit: usize) -> i32 {
    let core = AppCore::new();
    let items = core.audit_tail(limit);
    if items.is_empty() {
        println!("（暂无切换记录）");
        return EXIT_OK;
    }
    for it in items {
        let ts = it
            .get("ts")
            .and_then(|x| x.as_u64())
            .map(fmt_ts)
            .unwrap_or_else(|| "-".into());
        let ev = it.get("event").and_then(|x| x.as_str()).unwrap_or("-");
        let model = it
            .get("model")
            .or_else(|| it.get("to"))
            .and_then(|m| m.get("name"))
            .and_then(|x| x.as_str())
            .unwrap_or("-");
        let req = it
            .get("requestId")
            .and_then(|x| x.as_str())
            .unwrap_or("-");
        println!("{ts}  {ev:<18} {model:<32} {req}");
    }
    EXIT_OK
}

async fn cmd_doctor() -> i32 {
    let mut core = AppCore::new();
    let mut browser_ok = false;
    match core.cfg.find_browser() {
        Ok(p) => {
            browser_ok = true;
            println!("[√] 浏览器: {}", p.display());
        }
        Err(_) => println!("[×] 未找到 Chrome/Edge"),
    }
    let s = core.startup_probe().await;
    println!("[i] 最近一次降级: {}", core.last_degrade().unwrap_or_else(|| "无".into()));
    match s.browser_port {
        Some(p) => {
            println!("[√] CDP 会话: 端口 {p}");
        }
        None => println!("[×] CDP 会话: 受控浏览器未运行（auth login 可启动）"),
    }
    if s.status == "ready" {
        println!("[√] 登录态: {} · 套餐 {}", s.account, s.plan_type.unwrap_or_default());
        println!("[√] 接口连通: 探针通过");
        EXIT_OK
    } else {
        println!("[×] 登录态/接口: {}", s.message);
        if browser_ok {
            EXIT_AUTH
        } else {
            EXIT_NET
        }
    }
}

/* ---------- 格式化工具 ---------- */

fn fmt_percent(ratio: f64) -> String {
    format!("{:.2}%", (ratio.max(0.0)) * 100.0)
}

fn fmt_num(v: f64) -> String {
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    let (int, dec) = match s.split_once('.') {
        Some((a, b)) => (a, Some(b)),
        None => (s, None),
    };
    let mut grouped = String::new();
    let chars: Vec<char> = int.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if i > 0 && (chars.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(*c);
    }
    match dec {
        Some(d) if !d.is_empty() => format!("{grouped}.{d}"),
        _ => grouped,
    }
}

/// 毫秒时间戳 → 本地时间字符串（region 固定 cn-beijing，按 UTC+8 计算）
fn fmt_reset(ms: f64) -> String {
    match arkplan_core::authlog::parts_local(ms, 8 * 3600) {
        Some((y, m, d, hh, mm)) => format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}"),
        None => "不重置".into(),
    }
}

fn fmt_ts(ms: u64) -> String {
    match arkplan_core::authlog::parts_local(ms as f64, 8 * 3600) {
        Some((y, m, d, hh, mm)) => format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}"),
        None => "-".into(),
    }
}
