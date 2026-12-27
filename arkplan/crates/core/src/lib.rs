pub mod api;
pub mod auth;
pub mod authlog;
pub mod cdp;
pub mod config;
pub mod cred;
pub mod credits;
pub mod error;
pub mod model;
pub mod proxy;
pub mod state;

use crate::api::ArkClient;
use crate::auth::AuthContext;
use crate::cdp::Browser;
use crate::config::Config;
use crate::error::{CoreError, Result};
use crate::model::{
    ApplyOutcome, LatestModel, ModelRef, Preflight, StatusView, SubscriptionInfo, UsageAlert,
    UsageView, VerifyOutcome, WindowUsage,
};
use crate::state::Status;
use serde_json::{json, Value};
use std::time::Instant;

/// 核心应用：GUI 的唯一入口，所有业务逻辑都在这里。
pub struct AppCore {
    pub cfg: Config,
    client: ArkClient,
    browser: Option<Browser>,
    auth: Option<AuthContext>,
    pub status: Status,
    pub status_message: String,
    pub plan_type: Option<String>,
    last_snapshot: Option<ModelRef>,
    switch_target: Option<ModelRef>,
    switch_started: Option<Instant>,
    /// 最近一次预检的快照：apply 时用于校验当前模型未被并发修改。
    pending_preflight: Option<Preflight>,
    /// 跨进程写操作锁与获取时间（防止 GUI/托盘/CLI 并发覆盖写）
    switch_guard: Option<SwitchGuard>,
    switch_guard_at: Option<Instant>,
    /// 最近一次抵扣系数加载的元信息（数据时间 / 是否降级）
    credits_meta: Option<credits::CreditsMeta>,
    /// 系数抓取失败时间：10 分钟内不再重试，避免拖慢主流程
    credits_failed_at: Option<Instant>,
    /// 订阅信息（到期时间等）缓存：来自控制台订阅页，含抓取时间
    subscription: Option<(SubscriptionInfo, Instant)>,
    /// 订阅页抓取失败时间：5 分钟内不再重试，避免每 60 秒重复拉整页
    subscription_failed_at: Option<Instant>,
}

/// 写操作锁文件守卫：进程退出/离开作用域时删除锁文件。
struct SwitchGuard {
    path: std::path::PathBuf,
}

impl Drop for SwitchGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// 切换事务的有效期：预检后超过该时长未提交则视为放弃，锁可被后来者回收。
const SWITCH_TTL_SECS: u64 = 120;

impl AppCore {
    pub fn new() -> Self {
        let cfg = Config::load();
        let client = ArkClient::with_proxy(&cfg.region, proxy::resolve(&cfg).effective.as_deref());
        // 凭证持久化默认开启：启动时加载本地加密凭证，且必须先经只读探针校验才进入就绪
        let stored = if cfg.persist_auth_enabled() {
            cred::load(&cfg).map(|s| AuthContext::from_stored(s.cookie_header, s.csrf, s.account_id))
        } else {
            None
        };
        let (status, status_message) = if stored.is_some() {
            (Status::Unverified, "已找到本地凭证，尚未校验".to_string())
        } else {
            (Status::NotStarted, "尚未连接浏览器".to_string())
        };
        Self {
            cfg,
            client,
            browser: None,
            auth: stored,
            status,
            status_message,
            plan_type: None,
            last_snapshot: None,
            switch_target: None,
            switch_started: None,
            pending_preflight: None,
            switch_guard: None,
            switch_guard_at: None,
            credits_meta: None,
            credits_failed_at: None,
            subscription: None,
            subscription_failed_at: None,
        }
    }

    pub fn status_view(&self) -> StatusView {
        StatusView {
            status: self.status.as_str().to_string(),
            message: self.status_message.clone(),
            account: self
                .auth
                .as_ref()
                .map(|a| a.masked_account())
                .unwrap_or_else(|| "-".into()),
            plan_type: self.plan_type.clone(),
            region: self.cfg.region.clone(),
            browser_port: self.browser.as_ref().map(|b| b.port),
            usage_thresholds: self.cfg.usage_thresholds(),
            can_write: self.status == Status::Ready,
        }
    }

    fn fail(&mut self, msg: String) {
        self.status = Status::Failed;
        self.status_message = msg;
    }

    /// 凭证确认失效：清理内存与本地保存的凭证，切到「已过期」并要求重新登录。
    /// 只在**明确判定会话无效**时调用；CSRF 轮换、网络/限流/5xx/CDP 故障一律不走这里。
    fn degrade_auth(&mut self, msg: &str, action: &str, err: &CoreError) {
        authlog::record(&self.cfg, "degrade", action, &format!("reason={msg} err={err}"));
        self.auth = None;
        self.plan_type = None;
        self.last_snapshot = None;
        self.switch_target = None;
        self.switch_started = None;
        // 订阅信息属于账号维度：清缓存与失败冷却，避免换账号后显示旧套餐到期时间
        self.subscription = None;
        self.subscription_failed_at = None;
        self.release_switch();
        let _ = cred::clear(&self.cfg);
        self.status = Status::Expired;
        self.status_message = msg.to_string();
    }

    /// 临时错误：保留登录凭证与就绪状态，只在界面上提示。
    fn note_temp(&mut self, msg: &str) {
        self.status_message = msg.to_string();
    }

    /// 释放切换事务（锁文件 + 预检快照）。
    pub fn release_switch(&mut self) {
        self.switch_guard = None;
        self.switch_guard_at = None;
        self.pending_preflight = None;
    }

    /// 进程内单飞 + 跨进程锁文件；陈旧锁（>2 分钟）自动回收，避免崩溃后永久锁死。
    fn acquire_switch(&mut self) -> Result<()> {
        if let Some(at) = self.switch_guard_at {
            if at.elapsed().as_secs() < SWITCH_TTL_SECS {
                return Err(CoreError::Other(
                    "已有切换流程正在进行（可能来自主界面、托盘或 CLI），请先完成或取消".into(),
                ));
            }
            self.release_switch();
        }
        let path = self.cfg.switch_lock_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        for attempt in 0..2 {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut f) => {
                    use std::io::Write;
                    let _ = writeln!(f, "pid={} at={}", std::process::id(), now_ms());
                    self.switch_guard = Some(SwitchGuard { path });
                    self.switch_guard_at = Some(Instant::now());
                    return Ok(());
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let stale = std::fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .map(|d| d.as_secs() > SWITCH_TTL_SECS)
                        .unwrap_or(false);
                    if stale && attempt == 0 {
                        let _ = std::fs::remove_file(&path);
                        continue;
                    }
                    return Err(CoreError::Other(
                        "另一个切换操作正在进行（GUI/托盘/CLI），请稍后重试".into(),
                    ));
                }
                Err(e) => {
                    return Err(CoreError::Other(format!(
                        "无法创建切换锁 {}: {e}",
                        path.display()
                    )))
                }
            }
        }
        unreachable!()
    }

    /// 提交前校验事务仍在有效期内。
    fn ensure_switch_valid(&self) -> Result<()> {
        if self.switch_guard.is_none() {
            return Err(CoreError::Other("缺少切换事务：请重新预检".into()));
        }
        if self
            .switch_guard_at
            .map(|t| t.elapsed().as_secs() >= SWITCH_TTL_SECS)
            .unwrap_or(true)
        {
            return Err(CoreError::Other(
                "预检结果已超时（超过 2 分钟），请重新预检确认".into(),
            ));
        }
        Ok(())
    }

    /// 把当前登录态写入本地加密存储（仅在设置开启时；失败不影响业务）。
    fn persist_auth(&self) {
        if !self.cfg.persist_auth_enabled() {
            return;
        }
        if let Some(a) = &self.auth {
            let data = cred::StoredAuth {
                cookie_header: a.cookie_header.clone(),
                csrf: a.csrf.clone(),
                account_id: a.account_id.clone(),
            };
            let _ = cred::save(&self.cfg, &data);
        }
    }

    /// 是否开启凭证持久化。
    pub fn persist_auth_enabled(&self) -> bool {
        self.cfg.persist_auth_enabled()
    }

    /// 当前生效的代理（含系统代理兜底结果），供界面展示
    pub fn proxy_status(&self) -> proxy::ProxyStatus {
        proxy::resolve(&self.cfg)
    }

    /// 保存代理设置并立即重建 HTTP 客户端（无需重启）。
    pub fn set_proxy(&mut self, enabled: bool, url: &str) -> Result<proxy::ProxyStatus> {
        self.cfg.set_proxy_settings(&proxy::ProxySettings {
            enabled,
            url: url.trim().to_string(),
        })?;
        let st = proxy::resolve(&self.cfg);
        self.client.set_proxy(st.effective.as_deref());
        Ok(st)
    }

    /// 切换凭证持久化：开启时立即保存当前凭证，关闭时删除已落盘文件。
    pub fn set_persist_auth(&mut self, on: bool) -> Result<bool> {
        self.cfg.set_persist_auth(on)?;
        if on {
            self.persist_auth();
        } else {
            let _ = cred::clear(&self.cfg);
        }
        Ok(on)
    }

    /// 审计写入失败不静默：转记 auth.log，保证可追溯。
    fn audit(&self, entry: Value) {
        if let Err(e) = self.cfg.append_audit(&entry) {
            authlog::record(&self.cfg, "audit-fail", "write", &format!("err={e}"));
        }
    }

    /// 只读视图（不发起任何网络请求），供 CLI/调试使用。
    pub fn view(&self) -> StatusView {
        self.status_view()
    }

    /// 最近一次降级记录（读 logs/auth.log）。
    pub fn last_degrade(&self) -> Option<String> {
        authlog::last_degrade(&self.cfg)
    }

    /// 本地是否已保存加密凭证。
    pub fn has_stored_auth(&self) -> bool {
        self.cfg.auth_file().exists()
    }

    /// 退出登录：清 Cookie、关受控浏览器、删独立 profile 与本地凭证。
    pub async fn logout(&mut self) -> StatusView {
        // 独立进程（CLI `auth logout`）没有持有浏览器句柄：先接管仍在运行的受控浏览器，
        // 否则会跳过 clear_and_close，浏览器保持登录态、profile 也删不掉。
        if self.browser.is_none() {
            if let Some(b) = Browser::try_reuse(&self.cfg).await {
                self.browser = Some(b);
            }
        }
        if let Some(b) = &mut self.browser {
            let _ = b.clear_and_close().await;
        }
        self.browser = None;
        // 浏览器退出后仍可能短暂占用 profile 句柄：重试删除，失败如实告知
        let mut removed = !self.cfg.profile_dir.exists();
        for _ in 0..10 {
            if !self.cfg.profile_dir.exists() {
                removed = true;
                break;
            }
            if std::fs::remove_dir_all(&self.cfg.profile_dir).is_ok() {
                removed = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
        let _ = cred::clear(&self.cfg);

        self.auth = None;
        self.plan_type = None;
        self.last_snapshot = None;
        self.switch_target = None;
        self.switch_started = None;
        // 订阅信息属于账号维度：退出登录一并清理
        self.subscription = None;
        self.subscription_failed_at = None;
        self.release_switch();
        self.status = Status::NotStarted;
        self.status_message = if removed {
            "已退出登录".into()
        } else {
            "已退出登录，但浏览器数据目录未能完全删除（请关闭浏览器后重试）".into()
        };
        self.status_view()
    }

    /// 保留受控浏览器在本进程退出后继续运行（CLI `auth login` 成功后调用）：
    /// 后续进程通过 DevToolsActivePort 复用会话，避免登录命令一退出就把刚登录的浏览器杀掉。
    pub fn keep_browser_alive(&mut self) {
        if let Some(b) = self.browser.as_mut() {
            b.detach();
        }
    }

    /// 退出应用前优雅关闭受控浏览器（Browser.close + 等待退出）。
    /// GUI 的退出路径不执行析构（tao 在事件循环结束后直接 process::exit），
    /// 不能依赖 `Browser::drop` 来结束进程，否则会留下带登录态的孤儿浏览器。
    pub async fn shutdown_browser(&mut self) {
        if let Some(b) = self.browser.as_mut() {
            let _ = b.close().await;
        }
        self.browser = None;
    }

    /// 启动时静默探测：只复用仍在运行的受控浏览器，不弹新窗口。
    /// 探测成功且登录态有效则进入 Ready；否则保持原状等待用户手动登录。
    pub async fn startup_probe(&mut self) -> StatusView {
        if self.browser.is_none() {
            if let Some(b) = Browser::try_reuse(&self.cfg).await {
                self.browser = Some(b);
            }
        }
        if self.browser.is_some() || self.auth.is_some() {
            match self.probe().await {
                Ok(()) => {
                    self.status = Status::Ready;
                    self.status_message = if self.browser.is_some() {
                        "已自动连接浏览器会话".into()
                    } else {
                        "已恢复上次登录状态".into()
                    };
                    self.persist_auth();
                }
                Err(e) if e.is_session_invalid() => {
                    // probe 内部已重取凭证复核过，仍是明确的会话无效：可以降级
                    self.degrade_auth("登录凭证已失效，请重新登录", "startup_probe", &e);
                }
                Err(e) if e.is_csrf() => {
                    // 只是 CSRF 需要轮换（例如浏览器未运行无法重取）：保留凭证；
                    // 若之前尚未校验通过，则继续保持 Unverified，不谎报 ready
                    authlog::record(&self.cfg, "csrf-startup", "startup_probe", &format!("err={e}"));
                    if self.status == Status::Ready {
                        self.status = Status::Ready;
                    } else {
                        self.status = Status::Unverified;
                    }
                    self.note_temp("凭证需要刷新，已保留登录信息，稍后会自动重试");
                }
                Err(e) => {
                    // 网络/服务端/刷新失败都不等于登录失效：保留凭证与就绪态，仅提示
                    self.status_message = if e.is_temp() {
                        e.to_string()
                    } else {
                        "暂时无法连接接口，请稍后重试".into()
                    };
                    if self.auth.is_none() {
                        self.status = Status::NotStarted;
                        self.browser = None;
                    }
                }
            }
        }
        self.status_view()
    }

    /// 启动（或复用）受控浏览器，并打开控制台页面等待登录。
    pub async fn start_login(&mut self) -> Result<StatusView> {
        self.status = Status::Launching;
        self.status_message = "正在启动浏览器…".into();
        let res = async {
            if self.browser.is_none() {
                let b = Browser::launch(&self.cfg).await?;
                self.browser = Some(b);
            }
            let url = self.cfg.console_url();
            if let Err(e) = self.browser.as_ref().unwrap().open_page(&url).await {
                // 只有确认浏览器进程已退出才重建；否则保留正在登录的窗口，避免瞬断被 kill
                let alive = self
                    .browser
                    .as_mut()
                    .map(|b| b.is_alive())
                    .unwrap_or(false);
                if alive {
                    return Err(e);
                }
                self.browser = None;
                let b = Browser::launch(&self.cfg).await.map_err(|_| e)?;
                self.browser = Some(b);
                self.browser.as_ref().unwrap().open_page(&url).await?;
            }
            Ok::<(), CoreError>(())
        }
        .await;

        match res {
            Ok(()) => {
                self.status = Status::WaitingLogin;
                self.status_message =
                    "已打开火山引擎控制台。请在浏览器中完成登录，然后点击「检查登录状态」。".into();
            }
            Err(e) => self.fail(e.to_string()),
        }
        Ok(self.status_view())
    }

    /// 重新从浏览器读取 Cookie 并组装鉴权上下文。
    /// `allow_launch=false` 时不会在后台静默拉起浏览器（避免托盘/自动刷新时弹窗）。
    pub async fn refresh_auth(&mut self, allow_launch: bool) -> Result<()> {
        if self.browser.is_none() {
            if !allow_launch {
                return Err(CoreError::Temp(
                    "受控浏览器未运行，无法刷新登录凭证（本地凭证已保留）".into(),
                ));
            }
            let b = Browser::launch(&self.cfg).await?;
            self.browser = Some(b);
        }
        // 记录刷新前的账号，用于检测「在受控浏览器里直接切换了账号」
        let prev_account = self.auth.as_ref().and_then(|a| a.account_id.clone());
        // 冷启动时页面可能还没写入 csrfToken：最多等待 3 次（每次 1 秒）再判定
        let mut attempts = 0u32;
        let ctx = loop {
            let cookies = self.read_cookies().await?;
            match AuthContext::from_cookies(&cookies) {
                Ok(c) => break c,
                Err(e) if e.is_session_invalid() && attempts < 3 => {
                    attempts += 1;
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                }
                Err(e) => return Err(e),
            }
        };
        let next_account = ctx.account_id.clone();
        self.auth = Some(ctx);
        self.clear_subscription_on_account_change(&prev_account, &next_account);
        // 登录信息持久化：加密写入本地，重启后可直接复用
        self.persist_auth();
        Ok(())
    }

    /// 账号变化时清理订阅缓存与失败冷却（订阅信息属于账号维度）。
    fn clear_subscription_on_account_change(
        &mut self,
        prev_account: &Option<String>,
        next_account: &Option<String>,
    ) {
        if prev_account != next_account {
            self.subscription = None;
            self.subscription_failed_at = None;
        }
    }

    /// 读取受控浏览器 Cookie；CDP 瞬断先重连同一实例，不 kill 正在登录的窗口。
    async fn read_cookies(&mut self) -> Result<Vec<crate::cdp::Cookie>> {
        match self.browser.as_ref().unwrap().cookies().await {
            Ok(c) => Ok(c),
            Err(e) => {
                if let Some(b) = self.browser.as_mut() {
                    if b.reconnect().await.is_ok() {
                        b.cookies().await
                    } else {
                        Err(CoreError::Temp(format!(
                            "CDP 连接暂时不可用（已保留登录窗口）：{e}"
                        )))
                    }
                } else {
                    Err(CoreError::Temp(format!("浏览器连接不可用：{e}")))
                }
            }
        }
    }

    async fn ensure_auth(&mut self) -> Result<AuthContext> {
        if let Some(a) = &self.auth {
            // 本地恢复的凭证没有受控浏览器可重读，直接使用；失效由接口判定
            if a.is_fresh() || a.persisted {
                return Ok(a.clone());
            }
        }
        match self.refresh_auth(false).await {
            Ok(()) => self.auth.clone().ok_or_else(|| CoreError::AuthRequired(String::new())),
            Err(e) if self.auth.is_some() => {
                // 手里已有凭证：浏览器不可用等刷新失败不应影响本次请求
                authlog::record(&self.cfg, "refresh-fail", "ensure_auth", &format!("err={e}"));
                self.auth.clone().ok_or_else(|| CoreError::AuthRequired(String::new()))
            }
            Err(e) => Err(e),
        }
    }

    /// 用 AFP 接口做探针：同时验证鉴权并拿到 PlanType（后续列表接口的 BizInfo）。
    pub async fn probe(&mut self) -> Result<()> {
        let auth = self.ensure_auth().await?;
        match self.client.call("GetAgentPlanAFPUsage", json!({}), &auth).await {
            Ok(v) => {
                if let Some(pt) = v.pointer("/Result/PlanType").and_then(|x| x.as_str()) {
                    self.plan_type = Some(pt.to_string());
                }
                self.status = Status::Ready;
                self.status_message = "已连接，数据就绪".into();
                Ok(())
            }
            Err(CoreError::AuthExpired(detail)) => {
                // CSRF 轮换：重取凭证后重试一次；重取失败由调用方决定是否降级
                authlog::record(&self.cfg, "csrf-retry", "probe", &format!("CSRF 校验未通过{detail}，重新获取凭证后重试"));
                // 刷新失败只代表「无法复核」，不是会话失效：保留凭证并返回临时错误
                if let Err(re) = self.refresh_auth(false).await {
                    return Err(CoreError::Temp(format!(
                        "CSRF 需要刷新，但{re}（本地凭证已保留）"
                    )));
                }
                let auth2 = self.auth.clone().ok_or_else(|| CoreError::AuthRequired(String::new()))?;
                let v = self
                    .client
                    .call("GetAgentPlanAFPUsage", json!({}), &auth2)
                    .await?;
                if let Some(pt) = v.pointer("/Result/PlanType").and_then(|x| x.as_str()) {
                    self.plan_type = Some(pt.to_string());
                }
                self.status = Status::Ready;
                self.status_message = "凭证已刷新，数据就绪".into();
                Ok(())
            }
            Err(CoreError::AuthRequired(detail)) => {
                // 会话失效：先重取一次凭证做只读复核，仍失败才把 AuthRequired 抛给调用方
                authlog::record(&self.cfg, "session-retry", "probe", &format!("接口返回会话无效{detail}，重新获取凭证后复核"));
                // 刷新失败只代表「无法复核」，不能当作会话失效（避免误删有效凭证）
                if let Err(re) = self.refresh_auth(false).await {
                    return Err(CoreError::Temp(format!(
                        "会话校验需要复核，但{re}（本地凭证已保留）"
                    )));
                }
                let auth2 = self.auth.clone().ok_or_else(|| CoreError::AuthRequired(String::new()))?;
                let v = self
                    .client
                    .call("GetAgentPlanAFPUsage", json!({}), &auth2)
                    .await?;
                if let Some(pt) = v.pointer("/Result/PlanType").and_then(|x| x.as_str()) {
                    self.plan_type = Some(pt.to_string());
                }
                self.status = Status::Ready;
                self.status_message = "已连接，数据就绪".into();
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    /// 检查登录状态（不抛错，直接回状态给界面）。
    pub async fn check_login(&mut self) -> StatusView {
        // 只检查现有受控浏览器中的登录态：不在这里拉起新窗口，
        // 否则轮询「检查登录状态」会在后台反复启动浏览器/开标签页。
        match self.refresh_auth(false).await {
            Ok(()) => match self.probe().await {
                Ok(()) => {}
                Err(e) if e.is_auth() => {
                    self.status = Status::WaitingLogin;
                    self.status_message =
                        "尚未检测到有效登录，请在浏览器中登录后重试。".into();
                }
                Err(e) => self.fail(e.to_string()),
            },
            Err(e) if e.is_auth() => {
                self.status = Status::WaitingLogin;
                self.status_message = "浏览器中还没有登录态，请先登录火山引擎控制台。".into();
            }
            Err(e) if e.is_temp() => {
                // 浏览器未运行/CDP 暂不可用：提示重新打开，不当作失败弹窗
                self.status = Status::WaitingLogin;
                self.status_message =
                    format!("{e}；请点击「启动并登录」重新打开浏览器后重试");
            }
            Err(e) => self.fail(e.to_string()),
        }
        self.status_view()
    }

    /// 带重试的接口调用。
    /// - CSRF 失效：重取凭证后重试一次，**绝不降级、绝不删本地凭证**
    /// - 明确会话无效：先重取一次做只读确认，仍失败才降级
    /// - 其余错误（网络/限流/5xx/CDP）原样抛出，不动登录态
    async fn call(&mut self, action: &str, body: Value) -> Result<Value> {
        let auth = match self.ensure_auth().await {
            Ok(a) => a,
            Err(e) if e.is_session_invalid() => {
                // 浏览器里确实没有有效会话，且没有可用凭证
                self.degrade_auth("会话已失效，请重新登录", action, &e);
                return Err(e);
            }
            Err(e) => return Err(e),
        };

        match self.client.call(action, body.clone(), &auth).await {
            Ok(v) => Ok(v),
            Err(e) if e.is_csrf() => {
                authlog::record(&self.cfg, "csrf-retry", action, &format!("err={e}"));
                match self.refresh_auth(false).await {
                    Ok(()) => {
                        let Some(a2) = self.auth.clone() else {
                            return Err(e);
                        };
                        match self.client.call(action, body, &a2).await {
                            Ok(v) => {
                                self.status = Status::Ready;
                                Ok(v)
                            }
                            Err(e2) if e2.is_session_invalid() => {
                                // 重取凭证后仍明确会话无效 → 可以判定需要重新登录
                                self.degrade_auth("会话已失效，请重新登录", action, &e2);
                                Err(e2)
                            }
                            Err(e2) if e2.is_csrf() => {
                                self.note_temp("凭证校验未通过（CSRF），已保留登录信息，请稍后重试");
                                Err(e2)
                            }
                            Err(e2) => Err(e2),
                        }
                    }
                    Err(refresh_err) => {
                        // 浏览器未运行 / CDP 故障：无法刷新，但绝不删凭证
                        authlog::record(
                            &self.cfg,
                            "csrf-refresh-fail",
                            action,
                            &format!("err={refresh_err}"),
                        );
                        self.note_temp("暂时无法刷新凭证（浏览器不可用），已保留登录信息");
                        Err(refresh_err)
                    }
                }
            }
            Err(e) if e.is_session_invalid() => {
                authlog::record(&self.cfg, "session-invalid", action, &format!("err={e}"));
                // 只读探针：重取一次凭证再试，避免单次失败就清凭证
                match self.refresh_auth(false).await {
                    Ok(()) => {
                        let Some(a2) = self.auth.clone() else {
                            return Err(e);
                        };
                        match self.client.call(action, body, &a2).await {
                            Ok(v) => {
                                self.status = Status::Ready;
                                Ok(v)
                            }
                            Err(e2) => {
                                // 两次独立失败（中间已重取凭证）才允许降级；其它错误只提示
                                if crate::error::should_degrade(true, Some(&e2)) {
                                    self.degrade_auth("会话已失效，请重新登录", action, &e2);
                                } else if e2.is_csrf() {
                                    self.note_temp(
                                        "凭证校验未通过（CSRF），已保留登录信息，请稍后重试",
                                    );
                                }
                                Err(e2)
                            }
                        }
                    }
                    Err(refresh_err) => {
                        // 无法复核（浏览器未运行 / CDP 故障）：不能确认会话失效，保留凭证
                        authlog::record(
                            &self.cfg,
                            "session-probe-fail",
                            action,
                            &format!("err={refresh_err} first_err={e}"),
                        );
                        self.note_temp("暂时无法复核登录状态（浏览器不可用），已保留登录信息");
                        Err(refresh_err)
                    }
                }
            }
            Err(e) => Err(e),
        }
    }

    pub async fn usage(&mut self) -> Result<UsageView> {
        let v = self.call("GetAgentPlanAFPUsage", json!({})).await?;
        let r = v
            .get("Result")
            .ok_or_else(|| CoreError::Other("响应缺少 Result".into()))?;

        let plan_type = r
            .get("PlanType")
            .and_then(|x| x.as_str())
            .unwrap_or("unknown")
            .to_string();
        self.plan_type = Some(plan_type.clone());

        let mut windows = Vec::new();
        // 官方没有日额度限制，AFPDaily 无实际数据，只保留 5 小时 / 周 / 月三档
        for (json_key, key, label) in [
            ("AFPFiveHour", "5h", "近 5 小时"),
            ("AFPWeekly", "week", "近一周"),
            ("AFPMonthly", "month", "近一月"),
        ] {
            if let Some(w) = r.get(json_key) {
                let quota = num(w, "Quota");
                let used = num(w, "Used");
                let subscribe_at = num(w, "SubscribeTime");
                windows.push(WindowUsage {
                    key: key.into(),
                    label: label.into(),
                    quota,
                    used,
                    remaining: (quota - used).max(0.0),
                    ratio: if quota > 0.0 { used / quota } else { 0.0 },
                    reset_at: num(w, "ResetTime"),
                    subscribe_at,
                    active: subscribe_at != -1.0,
                });
            }
        }

        let thresholds = self.cfg.usage_thresholds();
        let alerts: Vec<UsageAlert> = windows
            .iter()
            .filter_map(|w| {
                thresholds
                    .get(&w.key)
                    .filter(|t| **t > 0.0 && w.ratio >= **t)
                    .map(|t| UsageAlert {
                        key: w.key.clone(),
                        label: w.label.clone(),
                        ratio: w.ratio,
                        threshold: *t,
                    })
            })
            .collect();

        Ok(UsageView {
            plan_type,
            account: self
                .auth
                .as_ref()
                .map(|a| a.masked_account())
                .unwrap_or_else(|| "-".into()),
            region: self.cfg.region.clone(),
            windows,
            has_reward: r.get("HasReward").and_then(|x| x.as_bool()).unwrap_or(false),
            alerts,
        })
    }

    /// 订阅信息（套餐到期时间等）：读取控制台订阅页 SSR 数据，缓存 10 分钟。
    /// 抓取/解析失败后冷却 5 分钟，避免每 60 秒刷新都重复拉整页；失败只影响到期时间展示。
    pub async fn subscription(&mut self, force: bool) -> Result<SubscriptionInfo> {
        if !force {
            if let Some((info, at)) = &self.subscription {
                if at.elapsed().as_secs() < 600 {
                    return Ok(info.clone());
                }
            }
            if let Some(at) = self.subscription_failed_at {
                if at.elapsed().as_secs() < 300 {
                    return Err(CoreError::Other("订阅信息暂不可用，稍后重试".into()));
                }
            }
        }
        // 认证问题直接返回，不进入失败冷却（重新登录后应能立即重试）
        let auth = self.ensure_auth().await?;
        let url = format!(
            "https://console.volcengine.com/ark/region:{}/subscription/agent-plan",
            self.cfg.region
        );
        let result = match self.client.get_page(&url, &auth).await {
            Ok(html) => parse_subscription(&html)
                .ok_or_else(|| CoreError::Other("订阅页中未找到套餐信息（页面可能已改版）".into())),
            Err(e) => Err(e),
        };
        match result {
            Ok(info) => {
                self.subscription_failed_at = None;
                self.subscription = Some((info.clone(), Instant::now()));
                Ok(info)
            }
            Err(e) => {
                self.subscription_failed_at = Some(Instant::now());
                Err(e)
            }
        }
    }

    async fn ensure_plan_type(&mut self) -> Result<String> {
        if let Some(p) = &self.plan_type {
            return Ok(p.clone());
        }
        let v = self.call("GetAgentPlanAFPUsage", json!({})).await?;
        let p = v
            .pointer("/Result/PlanType")
            .and_then(|x| x.as_str())
            .ok_or_else(|| CoreError::Other("无法从 AFP 接口推断套餐档位".into()))?
            .to_string();
        self.plan_type = Some(p.clone());
        Ok(p)
    }

    /// 拉取模型列表并附加文档抵扣系数（个人版口径）。系数失败不影响列表本身。
    pub async fn models(&mut self) -> Result<Vec<LatestModel>> {
        let mut list = self.models_basic().await?;
        self.attach_credits(&mut list).await;
        Ok(list)
    }

    /// 只拉模型列表，不抓取抵扣系数（CLI `--no-credits`）。
    pub async fn models_basic(&mut self) -> Result<Vec<LatestModel>> {
        let biz = self.ensure_plan_type().await?;
        let v = self
            .call(
                "ListAgentPlanLatestModel",
                json!({ "Edition": "personal", "BizInfo": biz }),
            )
            .await?;
        let arr = v
            .pointer("/Result/Data")
            .and_then(|x| x.as_array())
            .cloned()
            .unwrap_or_default();
        let mut list: Vec<LatestModel> = serde_json::from_value(Value::Array(arr))
            .map_err(|e| CoreError::Other(format!("解析模型列表失败: {e}")))?;
        for m in &mut list {
            m.display_name = m.alias_name();
            m.pretty_name = m.pretty_name();
            m.fill_description();
        }
        Ok(list)
    }

    /// 最近一次系数加载的元信息（数据时间 / 是否使用旧缓存）。
    pub fn credits_meta(&self) -> Option<credits::CreditsMeta> {
        self.credits_meta.clone()
    }

    /// 把文档系数附加到模型列表；任何失败都只写 note，不返回错误、不阻塞主流程。
    async fn attach_credits(&mut self, list: &mut [LatestModel]) {
        // 抓取失败后 10 分钟内不再重试，避免每次刷新都等超时
        let allow_fetch = self
            .credits_failed_at
            .map(|t| t.elapsed() > std::time::Duration::from_secs(600))
            .unwrap_or(true);
        match credits::load(&self.cfg, allow_fetch).await {
            Ok((c, stale)) => {
                self.credits_failed_at = None;
                self.credits_meta = Some(credits::CreditsMeta {
                    updated_at: c.fetched_at,
                    stale,
                    model_count: c.entries.len(),
                    source: c.source.clone(),
                });
                for m in list.iter_mut() {
                    apply_credit(m, &c.entries);
                }
            }
            Err(_) => {
                self.credits_failed_at = Some(Instant::now());
                self.credits_meta = Some(credits::CreditsMeta {
                    updated_at: 0,
                    stale: true,
                    model_count: 0,
                    source: "none".into(),
                });
                for m in list.iter_mut() {
                    m.credit = None;
                    m.credit_note = Some(if m.model_id.eq_ignore_ascii_case("auto") {
                        "按实际调度模型计费".to_string()
                    } else {
                        "系数获取失败".to_string()
                    });
                }
            }
        }
    }

    pub async fn preflight(&mut self, model_id: &str) -> Result<Preflight> {
        // 抢占切换事务（进程内单飞 + 跨进程锁文件），保证 pending 快照不被并发踩踏
        self.acquire_switch()?;
        let r = self.preflight_inner(model_id).await;
        if r.is_err() {
            self.release_switch();
        }
        r
    }

    async fn preflight_inner(&mut self, model_id: &str) -> Result<Preflight> {
        let list = self.models().await?;
        let target = find_model(&list, model_id)
            .ok_or_else(|| CoreError::Other(format!("目标模型不在候选列表中: {model_id}")))?;
        let current = list.iter().find(|m| m.enabled).map(to_ref);
        // 目标已是当前模型：在预检阶段即拦截，避免走到 apply 才报「已是当前」，
        // 也便于前端立即刷新「当前」标记，消除切换后 UI 状态错位导致的重复提示。
        if target.enabled {
            return Err(CoreError::Other("目标模型已是当前模型，无需切换".into()));
        }
        let mut warnings = vec![
            "切换为覆盖式写入：只提交目标模型，无版本号/幂等控制，多人同时修改会互相覆盖。".to_string(),
            "服务端生效存在延迟（控制台提示 3–5 分钟，实测 Enabled 标记通常数秒内翻转），提交成功不等于已生效。".to_string(),
            "提交后请以轮询核验结果为准确认实际生效状态。".to_string(),
        ];
        if let Some(load) = &target.load {
            // Load.Status=2 在接口语义中为「暂不可用」（见模型列表报告）
            if load.status == 2 {
                warnings.push(
                    "目标模型当前负载状态为「暂不可用」（Load.Status=2），切换后可能无法正常使用。"
                        .to_string(),
                );
            }
        }
        let pf = Preflight {
            current,
            target: to_ref(&target),
            warnings,
        };
        // 记录预检快照，供 apply 做并发一致性校验
        self.pending_preflight = Some(pf.clone());
        Ok(pf)
    }

    /// 提交切换（不等待生效），返回快照信息。
    pub async fn apply(&mut self, model_id: &str) -> Result<ApplyOutcome> {
        let r = self.apply_inner(model_id).await;
        // 无论成功失败，都结束本次切换事务并释放锁
        self.release_switch();
        r
    }

    async fn apply_inner(&mut self, model_id: &str) -> Result<ApplyOutcome> {
        self.ensure_switch_valid()?;
        let list = self.models().await?;
        let target = find_model(&list, model_id)
            .ok_or_else(|| CoreError::Other(format!("目标模型不在候选列表中: {model_id}")))?;
        if target.enabled {
            return Err(CoreError::Other("目标模型已是当前模型，无需切换".into()));
        }

        // 并发一致性校验：预检之后当前模型不允许发生变化，否则取消提交。
        let pf = self.pending_preflight.as_ref().ok_or_else(|| {
            CoreError::Other("缺少预检结果：请回到模型列表点击目标模型重新预检".into())
        })?;
        if pf.target.model_id != target.model_id {
            return Err(CoreError::Other(
                "预检目标与提交目标不一致，已取消提交，请重新预检".into(),
            ));
        }
        let cur = list.iter().find(|m| m.enabled).map(to_ref);
        match (&pf.current, &cur) {
            (Some(p), Some(c)) if p.model_id == c.model_id => {}
            (Some(p), Some(c)) => {
                return Err(CoreError::Other(format!(
                    "当前模型已变化：预检时为 {}，现在为 {}。已取消提交，请重新预检确认。",
                    p.name, c.name
                )))
            }
            (Some(p), None) => {
                return Err(CoreError::Other(format!(
                    "当前模型异常：预检时为 {}，现在列表中没有任何生效模型。已取消提交，请刷新后重新预检。",
                    p.name
                )))
            }
            (None, Some(c)) => {
                return Err(CoreError::Other(format!(
                    "当前模型已变化：预检时没有生效模型，现在为 {}。已取消提交，请重新预检。",
                    c.name
                )))
            }
            (None, None) => {}
        }

        let from = cur;
        let out = self.do_apply(to_ref(&target), from, "switch").await;
        if out.is_ok() {
            self.pending_preflight = None;
        }
        out
    }

    async fn do_apply(
        &mut self,
        target: ModelRef,
        from: Option<ModelRef>,
        action: &str,
    ) -> Result<ApplyOutcome> {
        self.audit(json!({
            "ts": now_ms(),
            "event": format!("{action}_request"),
            "account": self.auth.as_ref().map(|a| a.masked_account()),
            "from": from,
            "to": target,
            "region": self.cfg.region,
        }));

        // 提交前就记录快照：即使请求超时/响应丢失，也保留回滚与核验依据。
        self.last_snapshot = from.clone();
        self.switch_target = Some(target.clone());
        self.switch_started = Some(Instant::now());

        let v = match self
            .call(
                "ApplyAgentPlanLatestModel",
                json!({ "ModelId": target.model_id, "OutputName": target.output_name }),
            )
            .await
        {
            Ok(v) => v,
            Err(e) => {
                // 设计约定：写失败立即只读回查实际状态，便于判断是否已落地/需回滚
                let actual = self
                    .models()
                    .await
                    .ok()
                    .and_then(|l| l.iter().find(|m| m.enabled).map(|m| m.alias_name()))
                    .unwrap_or_else(|| "未知".into());
                return Err(CoreError::Other(format!(
                    "{e}（写入失败后回查：当前实际模型 {actual}；如与服务端状态不符可执行回滚）"
                )));
            }
        };
        let request_id = v
            .pointer("/ResponseMetadata/RequestId")
            .and_then(|x| x.as_str())
            .map(|s| s.to_string());

        self.audit(json!({
            "ts": now_ms(),
            "event": format!("{action}_accepted"),
            "requestId": request_id,
            "to": target,
        }));

        Ok(ApplyOutcome {
            request_id,
            from,
            to: target,
            message: "切换请求已提交，正在等待服务端生效（通常 3–5 分钟）".into(),
        })
    }

    /// 轮询核验：界面每 5 秒调用一次。
    pub async fn verify(&mut self) -> Result<VerifyOutcome> {
        let elapsed = self
            .switch_started
            .map(|t| t.elapsed().as_secs())
            .unwrap_or(0);
        let list = self.models().await?;
        let current = list.iter().find(|m| m.enabled).map(to_ref);

        let target = match &self.switch_target {
            Some(t) => t.clone(),
            None => {
                return Ok(VerifyOutcome {
                    state: "unknown".into(),
                    current,
                    elapsed_secs: elapsed,
                    message: "没有待核验的切换操作".into(),
                })
            }
        };

        let effective = current
            .as_ref()
            .map(|c| c.model_id == target.model_id)
            .unwrap_or(false);

        if effective {
            self.audit(json!({
                "ts": now_ms(),
                "event": "switch_effective",
                "model": target,
                "elapsedSecs": elapsed,
            }));
            self.switch_target = None;
            Ok(VerifyOutcome {
                state: "effective".into(),
                current,
                elapsed_secs: elapsed,
                message: format!("已生效：当前模型为 {}", target.name),
            })
        } else if elapsed < 360 {
            Ok(VerifyOutcome {
                state: "pending".into(),
                current,
                elapsed_secs: elapsed,
                message: format!("等待生效中（已 {} 秒）", elapsed),
            })
        } else {
            Ok(VerifyOutcome {
                state: "not_effective".into(),
                current,
                elapsed_secs: elapsed,
                message: "超过 6 分钟仍未检测到目标模型生效，请核对当前状态或使用回滚".into(),
            })
        }
    }

    /// 回滚到切换前的模型（仍需用户显式确认后调用）。
    /// 独立进程（CLI）没有内存快照时，从本地审计日志恢复最近一次写入前的模型。
    pub async fn rollback(&mut self) -> Result<ApplyOutcome> {
        self.acquire_switch()?;
        let r = self.rollback_inner().await;
        self.release_switch();
        r
    }

    async fn rollback_inner(&mut self) -> Result<ApplyOutcome> {
        let snap = match self.last_snapshot.clone() {
            Some(s) => Some(s),
            None => self.snapshot_from_audit(),
        };
        let snap = snap
            .ok_or_else(|| CoreError::Other("没有可用的回滚快照（内存与本地审计日志中均无切换记录）".into()))?;
        let list = self.models().await?;
        if let Some(cur) = list.iter().find(|m| m.enabled) {
            if cur.model_id == snap.model_id {
                return Err(CoreError::Other("当前已是回滚目标模型".into()));
            }
        }
        let from = list.iter().find(|m| m.enabled).map(to_ref);
        self.do_apply(snap, from, "rollback").await
    }

    /// 从审计日志取最近一次写请求的来源模型（即当前内存快照在独立进程下的等价物）。
    fn snapshot_from_audit(&self) -> Option<ModelRef> {
        let text = std::fs::read_to_string(self.cfg.audit_path()).ok()?;
        for line in text.lines().rev() {
            let Ok(v) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let ev = v.get("event").and_then(|x| x.as_str()).unwrap_or("");
            if !ev.ends_with("_request") {
                continue;
            }
            let f = v.get("from")?;
            if f.is_null() {
                continue;
            }
            return Some(ModelRef {
                model_id: f.get("model_id")?.as_str()?.to_string(),
                output_name: f.get("output_name")?.as_str()?.to_string(),
                name: f
                    .get("name")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string(),
            });
        }
        None
    }

    pub fn audit_tail(&self, n: usize) -> Vec<Value> {
        let text = std::fs::read_to_string(self.cfg.audit_path()).unwrap_or_default();
        let mut items: Vec<Value> = text
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .collect();
        let start = items.len().saturating_sub(n);
        items.split_off(start)
    }
}

impl Default for AppCore {
    fn default() -> Self {
        Self::new()
    }
}

fn to_ref(m: &LatestModel) -> ModelRef {
    ModelRef {
        model_id: m.model_id.clone(),
        output_name: m.output_name.clone(),
        name: m.alias_name(),
    }
}

/// 支持三种匹配：ModelId、OutputName、ModelName（大小写不敏感）。
fn find_model<'a>(list: &'a [LatestModel], key: &str) -> Option<&'a LatestModel> {
    let k = key.trim().to_lowercase();
    list.iter().find(|m| {
        m.model_id.to_lowercase() == k
            || m.output_name.to_lowercase() == k
            || (!m.model_name.is_empty() && m.model_name.to_lowercase() == k)
    })
}

fn num(v: &Value, key: &str) -> f64 {
    v.get(key).and_then(|x| x.as_f64()).unwrap_or(0.0)
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// 用接口返回的多个名字（ModelName / OutputName / ModelId / 展示别名）归一化后匹配文档行。
fn apply_credit(m: &mut LatestModel, entries: &[credits::DocCredit]) {
    if m.model_id.eq_ignore_ascii_case("auto") {
        m.credit = None;
        m.credit_note = Some("按实际调度模型计费".to_string());
        return;
    }
    let candidates = [
        m.model_name.as_str(),
        m.output_name.as_str(),
        m.model_id.as_str(),
        m.display_name.as_str(),
    ];
    for name in candidates {
        let key = credits::canonical(name);
        if key.is_empty() {
            continue;
        }
        if let Some(e) = entries.iter().find(|e| e.key == key) {
            m.credit = Some(e.clone());
            m.credit_note = None;
            return;
        }
    }
    m.credit = None;
    m.credit_note = Some("未收录".to_string());
}

/* ---------------- 订阅信息解析 ---------------- */

/// 从控制台订阅页 HTML 中读取订阅信息。
/// 页面在 `<script>` 里注入 `_ROUTER_DATA = {…}`，其中
/// `loaderData["(region)/subscription/agent-plan/page"].bootstrap.subscription`
/// 含 StartTime / EndTime / Status / Period 等字段。
fn parse_subscription(html: &str) -> Option<SubscriptionInfo> {
    let data = extract_router_data(html)?;
    let loader = data.get("loaderData")?.as_object()?;
    for (key, value) in loader {
        if !key.contains("subscription/agent-plan/page") {
            continue;
        }
        let sub = value.pointer("/bootstrap/subscription")?;
        return Some(SubscriptionInfo {
            plan_type: str_field(sub, "planType"),
            status: str_field(sub, "Status"),
            start_at: sub
                .get("StartTime")
                .and_then(|x| x.as_str())
                .and_then(parse_iso_utc_ms),
            end_at: sub
                .get("EndTime")
                .and_then(|x| x.as_str())
                .and_then(parse_iso_utc_ms),
            period: str_field(sub, "Period"),
            auto_renew: sub
                .get("EnableAutoRenew")
                .and_then(|x| x.as_bool())
                .unwrap_or(false),
        });
    }
    None
}

fn str_field(v: &Value, key: &str) -> String {
    v.get(key).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

/// 提取 `_ROUTER_DATA = {…}` 的 JSON 对象（跳过字符串内的括号与转义）。
fn extract_router_data(html: &str) -> Option<Value> {
    let marker = "_ROUTER_DATA";
    let mut from = 0;
    while let Some(rel) = html[from..].find(marker) {
        let pos = from + rel + marker.len();
        from = pos;
        let rest = &html[pos..];
        let Some(eq) = rest.find('=') else { return None };
        let after = rest[eq + 1..].trim_start();
        if !after.starts_with('{') {
            continue;
        }
        if let Some(v) = json_object_at(after) {
            return Some(v);
        }
    }
    None
}

/// 从 `{` 开始做括号匹配，截取并解析一个 JSON 对象。
fn json_object_at(s: &str) -> Option<Value> {
    let mut depth = 0i32;
    let mut in_str = false;
    let mut escaped = false;
    for (i, &b) in s.as_bytes().iter().enumerate() {
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return serde_json::from_str(&s[..=i]).ok();
                }
            }
            _ => {}
        }
    }
    None
}

/// 解析 `YYYY-MM-DDTHH:MM:SSZ`（UTC）为毫秒时间戳。
fn parse_iso_utc_ms(s: &str) -> Option<i64> {
    let s = s.trim();
    let (date, time) = s.split_once('T')?;
    let mut d = date.split('-');
    let y: i64 = d.next()?.parse().ok()?;
    let m: u32 = d.next()?.parse().ok()?;
    let day: u32 = d.next()?.parse().ok()?;
    let time = time.trim_end_matches('Z');
    let mut t = time.split(':');
    let hh: i64 = t.next()?.parse().ok()?;
    let mm: i64 = t.next()?.parse().ok()?;
    let ss: i64 = t.next().unwrap_or("0").parse().ok()?;
    let days = days_from_civil(y, m, day);
    Some((days * 86_400 + hh * 3_600 + mm * 60 + ss) * 1000)
}

/// 公历日期 → 自 1970-01-01 起的天数（Howard Hinnant 算法，与 authlog 的 civil_from_days 互逆）。
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"<html><body><script>_ROUTER_DATA = {"loaderData":{"layout":{"x":1},"(region)/subscription/agent-plan/page":{"bootstrap":{"scope":{"accountId":1},"subscription":{"planType":"medium","reclaimed":false,"renewMaxTime":11,"EnableAutoRenew":true,"Quantity":1,"Status":"Running","StartTime":"2026-11-10T09:40:17Z","EndTime":"2028-01-10T15:59:59Z","Period":"monthly","InstanceID":"Ark_subscription1"},"codingPlanConfig":{"models":[]}}}}} ;</script></body></html>"#;

    #[test]
    fn parses_subscription_from_router_data() {
        let info = parse_subscription(PAGE).expect("subscription");
        assert_eq!(info.plan_type, "medium");
        assert_eq!(info.status, "Running");
        assert_eq!(info.period, "monthly");
        assert!(info.auto_renew);
        assert_eq!(info.start_at, Some(1_794_303_617_000)); // 2026-11-10 09:40:17Z
        assert_eq!(info.end_at, Some(1_831_132_799_000)); // 2028-01-10 15:59:59Z
    }

    #[test]
    fn missing_router_data_returns_none() {
        assert!(parse_subscription("<html>login page</html>").is_none());
        assert!(parse_iso_utc_ms("not a date").is_none());
    }

    fn test_core(tag: &str) -> (AppCore, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("arkplan-core-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = crate::config::Config {
            data_dir: dir.clone(),
            profile_dir: dir.join("profile"),
            region: "cn-beijing".into(),
            chrome_path: None,
        };
        let core = AppCore {
            cfg,
            client: crate::api::ArkClient::with_proxy("cn-beijing", None),
            browser: None,
            auth: None,
            status: Status::Ready,
            status_message: String::new(),
            plan_type: None,
            last_snapshot: None,
            switch_target: None,
            switch_started: None,
            pending_preflight: None,
            switch_guard: None,
            switch_guard_at: None,
            credits_meta: None,
            credits_failed_at: None,
            subscription: Some((
                SubscriptionInfo {
                    plan_type: "medium".into(),
                    ..Default::default()
                },
                Instant::now(),
            )),
            subscription_failed_at: Some(Instant::now()),
        };
        (core, dir)
    }

    #[test]
    fn degrade_auth_clears_subscription_cache() {
        let (mut core, dir) = test_core("degrade-sub");
        core.degrade_auth("test", "test", &CoreError::AuthRequired(String::new()));
        assert!(core.subscription.is_none(), "降级后不应保留旧账号的订阅缓存");
        assert!(core.subscription_failed_at.is_none(), "降级后应重置订阅失败冷却");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn logout_clears_subscription_cache() {
        let (mut core, dir) = test_core("logout-sub");
        core.logout().await;
        assert!(core.subscription.is_none(), "退出登录后不应保留旧账号的订阅缓存");
        assert!(core.subscription_failed_at.is_none(), "退出登录后应重置订阅失败冷却");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn account_change_clears_subscription_cache() {
        let (mut core, dir) = test_core("account-change");
        // 同一账号刷新凭证：保留缓存
        core.clear_subscription_on_account_change(&Some("a".into()), &Some("a".into()));
        assert!(core.subscription.is_some());
        // 账号变化：清缓存与失败冷却
        core.clear_subscription_on_account_change(&Some("a".into()), &Some("b".into()));
        assert!(core.subscription.is_none(), "换账号后不应保留旧账号的订阅缓存");
        assert!(core.subscription_failed_at.is_none(), "换账号后应重置订阅失败冷却");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
