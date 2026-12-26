use crate::error::{CoreError, Result};
use std::path::{Path, PathBuf};

/// 运行期配置：全部落在 %LOCALAPPDATA%\ArkPlanTool 下，避免污染用户目录。
#[derive(Clone)]
pub struct Config {
    pub data_dir: PathBuf,
    pub profile_dir: PathBuf,
    pub region: String,
    pub chrome_path: Option<PathBuf>,
}

impl Config {
    pub fn load() -> Self {
        let data_dir = std::env::var("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir())
            .join("ArkPlanTool");
        let _ = std::fs::create_dir_all(&data_dir);
        let profile_dir = data_dir.join("chrome-profile");
        Self {
            data_dir,
            profile_dir,
            region: "cn-beijing".to_string(),
            chrome_path: None,
        }
    }

    pub fn settings_path(&self) -> PathBuf {
        self.data_dir.join("settings.json")
    }

    pub fn audit_path(&self) -> PathBuf {
        self.data_dir.join("audit.jsonl")
    }

    /// 加密保存的登录凭证（DPAPI，仅当前 Windows 用户可解密）
    pub fn auth_file(&self) -> PathBuf {
        self.data_dir.join("auth.bin")
    }

    /// 登录态事件日志
    pub fn auth_log_path(&self) -> PathBuf {
        self.data_dir.join("logs").join("auth.log")
    }

    /// 跨进程写操作锁（GUI / 托盘 / CLI 共用）
    pub fn switch_lock_path(&self) -> PathBuf {
        self.data_dir.join("switch.lock")
    }

    pub fn console_url(&self) -> String {
        format!(
            "https://console.volcengine.com/ark/region:{}/subscription/agent-plan",
            self.region
        )
    }

    /// 用量告警阈值（0.0–1.0，按窗口 key）。0 表示该窗口不告警。
    pub fn usage_thresholds(&self) -> std::collections::BTreeMap<String, f64> {
        let mut out = std::collections::BTreeMap::new();
        if let Some(v) = self.read_settings().and_then(|v| v.get("usageThresholds").cloned()) {
            if let Some(map) = v.as_object() {
                for (k, val) in map {
                    if let Some(f) = val.as_f64() {
                        if (0.0..=1.0).contains(&f) {
                            out.insert(k.clone(), f);
                        }
                    }
                }
            }
        }
        out
    }

    pub fn set_usage_thresholds(&self, thresholds: &std::collections::BTreeMap<String, f64>) -> Result<()> {
        // 写入端与读取端保持同一套约束：只接受 5h/week/month，比例必须在 0..=1
        let allowed = ["5h", "week", "month"];
        for (k, v) in thresholds {
            if !allowed.contains(&k.as_str()) {
                return Err(crate::error::CoreError::Other(format!("未知的用量窗口: {k}")));
            }
            if !(0.0..=1.0).contains(v) {
                return Err(crate::error::CoreError::Other(format!(
                    "阈值比例超出范围（{k}={v}，应在 0–1）"
                )));
            }
        }
        let mut v = self.read_settings().unwrap_or_else(|| serde_json::json!({}));
        v["usageThresholds"] = serde_json::json!(thresholds);
        write_atomic(&self.settings_path(), &serde_json::to_vec_pretty(&v)?)?;
        Ok(())
    }

    /// 是否把登录凭证加密落盘。默认开启：登录成功即自动 DPAPI 加密保存，
    /// 重启后直接复用、无需再开浏览器；可在设置中关闭（关闭会删除已落盘文件）。
    pub fn persist_auth_enabled(&self) -> bool {
        self.read_settings()
            .and_then(|v| v.get("persistAuth").and_then(|b| b.as_bool()))
            .unwrap_or(true)
    }

    pub fn set_persist_auth(&self, on: bool) -> Result<()> {
        let mut v = self.read_settings().unwrap_or_else(|| serde_json::json!({}));
        v["persistAuth"] = serde_json::json!(on);
        write_atomic(&self.settings_path(), &serde_json::to_vec_pretty(&v)?)?;
        Ok(())
    }

    /// 「退出」时是否保留受控浏览器继续运行：下次启动通过 DevToolsActivePort 自动复用会话。
    /// 默认关闭（退出即关闭浏览器，不留后台进程与调试端口）。
    pub fn keep_browser_on_quit(&self) -> bool {
        self.read_settings()
            .and_then(|v| v.get("keepBrowserOnQuit").and_then(|b| b.as_bool()))
            .unwrap_or(false)
    }

    pub fn set_keep_browser_on_quit(&self, on: bool) -> Result<()> {
        let mut v = self.read_settings().unwrap_or_else(|| serde_json::json!({}));
        v["keepBrowserOnQuit"] = serde_json::json!(on);
        write_atomic(&self.settings_path(), &serde_json::to_vec_pretty(&v)?)?;
        Ok(())
    }

    /// 主界面是否展示「当前模型」大卡片（默认关闭）
    pub fn show_current_model(&self) -> bool {
        self.read_settings()
            .and_then(|v| v.get("showCurrentModel").and_then(|b| b.as_bool()))
            .unwrap_or(false)
    }

    pub fn set_show_current_model(&self, on: bool) -> Result<()> {
        let mut v = self.read_settings().unwrap_or_else(|| serde_json::json!({}));
        v["showCurrentModel"] = serde_json::json!(on);
        write_atomic(&self.settings_path(), &serde_json::to_vec_pretty(&v)?)?;
        Ok(())
    }

    pub(crate) fn read_settings(&self) -> Option<serde_json::Value> {
        let s = std::fs::read_to_string(self.settings_path()).ok()?;
        serde_json::from_str(&s).ok()
    }

    /// 追加审计记录；失败返回错误，由调用方记录到 auth.log，避免静默丢失。
    pub fn append_audit(&self, entry: &serde_json::Value) -> std::io::Result<()> {
        use std::io::Write;
        // 简单轮转：超过 4MB 时保留最近约 1/4，防止无限增长拖慢 audit_tail
        if let Ok(m) = std::fs::metadata(self.audit_path()) {
            if m.len() > 4 * 1024 * 1024 {
                if let Ok(text) = std::fs::read_to_string(self.audit_path()) {
                    let lines: Vec<&str> = text.lines().collect();
                    let keep = lines.len() / 4;
                    let start = lines.len().saturating_sub(keep);
                    // 轮转是尽力而为：失败不影响随后的追加
                    let _ = write_atomic(
                        self.audit_path().as_path(),
                        format!("{}\n", lines[start..].join("\n")).as_bytes(),
                    );
                }
            }
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.audit_path())?;
        writeln!(f, "{}", entry)?;
        f.sync_data().ok();
        Ok(())
    }

    /// 只做本地发现：常见安装目录 → PATH。找不到则报错，不静默降级。
    pub fn find_browser(&self) -> Result<PathBuf> {
        if let Some(p) = &self.chrome_path {
            if p.is_file() {
                return Ok(p.clone());
            }
        }
        // 1) 注册表 App Paths（覆盖非默认安装位置）。
        //    直接读注册表而不是拉起 reg.exe：GUI 进程没有控制台，派生控制台程序会闪一个黑框。
        #[cfg(windows)]
        for exe in ["chrome.exe", "msedge.exe"] {
            use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
            use winreg::RegKey;
            let key = format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{exe}");
            for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
                if let Ok(k) = RegKey::predef(hive).open_subkey(&key) {
                    if let Ok(p) = k.get_value::<String, _>("") {
                        let p = PathBuf::from(p.trim().trim_matches('"'));
                        if p.is_file() {
                            return Ok(p);
                        }
                    }
                }
            }
        }
        let mut candidates: Vec<PathBuf> = Vec::new();
        for env in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
            if let Ok(base) = std::env::var(env) {
                let base = PathBuf::from(base);
                candidates.push(base.join(r"Google\Chrome\Application\chrome.exe"));
                candidates.push(base.join(r"Microsoft\Edge\Application\msedge.exe"));
            }
        }
        for c in candidates {
            if c.is_file() {
                return Ok(c);
            }
        }
        // PATH 中直接可执行的 chrome / msedge
        if let Ok(path) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path) {
                for exe in ["chrome.exe", "msedge.exe"] {
                    let p = dir.join(exe);
                    if p.is_file() {
                        return Ok(p);
                    }
                }
            }
        }
        Err(CoreError::BrowserNotFound)
    }

    pub fn ensure_profile_dir(&self) -> Result<()> {
        std::fs::create_dir_all(&self.profile_dir)?;
        Ok(())
    }

    pub fn devtools_port_file(&self) -> PathBuf {
        self.profile_dir.join("DevToolsActivePort")
    }
}

/// 原子写文件：先写同目录临时文件再 rename，避免写到一半崩溃留下残缺的
/// settings / 审计 / 日志（残缺的 settings.json 会被静默当成默认值）。
/// rename 失败（例如目标正被其它进程短暂打开）时退化为直接写，保证功能不受影响。
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, bytes)?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            std::fs::write(path, bytes).map_err(|_| e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_config(tag: &str) -> Config {
        let dir = std::env::temp_dir().join(format!("arkplan-cfg-test-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Config {
            profile_dir: dir.join("profile"),
            data_dir: dir,
            region: "cn-beijing".to_string(),
            chrome_path: None,
        }
    }

    #[test]
    fn persist_auth_defaults_on_and_keep_browser_defaults_off() {
        let cfg = temp_config("defaults");
        assert!(cfg.persist_auth_enabled(), "凭证持久化应默认开启");
        assert!(!cfg.keep_browser_on_quit(), "退出保留浏览器应默认关闭");
        cfg.set_persist_auth(false).unwrap();
        cfg.set_keep_browser_on_quit(true).unwrap();
        assert!(!cfg.persist_auth_enabled());
        assert!(cfg.keep_browser_on_quit());
        let _ = std::fs::remove_dir_all(&cfg.data_dir);
    }

    #[test]
    fn write_atomic_replaces_content_and_leaves_no_temp() {
        let cfg = temp_config("atomic");
        let path = cfg.data_dir.join("settings.json");
        write_atomic(&path, b"{\"a\":1}").unwrap();
        write_atomic(&path, b"{\"a\":2}").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"{\"a\":2}", "应整体替换为新内容");
        let tmp = PathBuf::from(format!("{}.tmp", path.display()));
        assert!(!tmp.exists(), "临时文件不应残留: {}", tmp.display());
        let _ = std::fs::remove_dir_all(&cfg.data_dir);
    }

    #[test]
    fn show_current_model_defaults_off_and_persists() {
        let cfg = temp_config("showmodel");
        // 无 settings.json 时默认关闭
        assert!(!cfg.show_current_model());
        // 写入后立即生效（同一进程内重新读取文件）
        cfg.set_show_current_model(true).unwrap();
        assert!(cfg.show_current_model());
        // 模拟重启：新建 Config 指向同一目录
        let reloaded = Config {
            profile_dir: cfg.profile_dir.clone(),
            data_dir: cfg.data_dir.clone(),
            region: cfg.region.clone(),
            chrome_path: None,
        };
        assert!(reloaded.show_current_model(), "开关状态应在重启后保持");
        cfg.set_show_current_model(false).unwrap();
        assert!(!cfg.show_current_model());
        let _ = std::fs::remove_dir_all(&cfg.data_dir);
    }
}
