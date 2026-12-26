//! 网络代理：可选的显式代理配置。
//!
//! 默认关闭（直连）。开启后：
//! - 填了地址 → 使用该地址（支持 `host:port`、`http://host:port`、`socks5://host:port`）；
//! - 未填地址 → 读取当前 Windows 用户的系统代理（WinINET，即「Internet 选项 → 连接 → 局域网设置」）。
//!
//! 注意：reqwest 只认环境变量代理，不读 WinINET，所以系统代理需要在这里显式读取。

use crate::config::Config;
use crate::error::{CoreError, Result};
use serde::{Deserialize, Serialize};

/// 代理设置（持久化在 settings.json 的 `proxy` 字段）
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProxySettings {
    pub enabled: bool,
    /// 用户填写的代理地址；为空表示使用系统代理
    #[serde(default)]
    pub url: String,
}

/// 实际生效的代理（给界面展示用）
#[derive(Debug, Clone, Serialize, Default)]
pub struct ProxyStatus {
    pub enabled: bool,
    /// 用户填写的地址（可能为空）
    pub url: String,
    /// 实际使用的代理地址；None 表示直连
    pub effective: Option<String>,
    /// 来源：manual / system / none
    pub source: String,
    /// 说明（例如系统代理未开启、地址格式无效）
    pub message: String,
}

impl Config {
    pub fn proxy_settings(&self) -> ProxySettings {
        let v = self.read_settings().and_then(|v| v.get("proxy").cloned());
        match v {
            Some(p) => ProxySettings {
                enabled: p.get("enabled").and_then(|b| b.as_bool()).unwrap_or(false),
                url: p
                    .get("url")
                    .and_then(|s| s.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string(),
            },
            None => ProxySettings::default(),
        }
    }

    pub fn set_proxy_settings(&self, p: &ProxySettings) -> Result<()> {
        let url = p.url.trim();
        if !url.is_empty() {
            normalize_proxy_url(url)?;
        }
        let mut v = self.read_settings().unwrap_or_else(|| serde_json::json!({}));
        v["proxy"] = serde_json::json!({ "enabled": p.enabled, "url": url });
        crate::config::write_atomic(&self.settings_path(), &serde_json::to_vec_pretty(&v)?)?;
        Ok(())
    }
}

/// 校验并规范化代理地址：`host:port` → `http://host:port`。
pub fn normalize_proxy_url(raw: &str) -> Result<String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(CoreError::Other("代理地址不能为空".into()));
    }
    let with_scheme = if s.contains("://") {
        s.to_string()
    } else {
        format!("http://{s}")
    };
    let rest = with_scheme.split_once("://").map(|(_, r)| r).unwrap_or("");
    let host_port = rest.split('/').next().unwrap_or("");
    let (host, port) = host_port.rsplit_once(':').unwrap_or((host_port, ""));
    if host.is_empty() {
        return Err(CoreError::Other(format!("代理地址无效: {raw}")));
    }
    match port.parse::<u16>() {
        Ok(p) if p > 0 => Ok(with_scheme),
        _ => Err(CoreError::Other(format!(
            "代理地址需要包含端口，例如 127.0.0.1:7890（当前: {raw}）"
        ))),
    }
}

/// 读取当前 Windows 用户的系统代理（WinINET）。
/// 返回 `(代理地址, 说明)`；未开启或读取失败时地址为 None。
#[cfg(windows)]
pub fn system_proxy() -> (Option<String>, String) {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let key = match RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings")
    {
        Ok(k) => k,
        Err(e) => return (None, format!("读取系统代理失败: {e}")),
    };
    let enabled: u32 = key.get_value("ProxyEnable").unwrap_or(0);
    if enabled == 0 {
        return (None, "系统代理未开启".into());
    }
    let server: String = key.get_value("ProxyServer").unwrap_or_default();
    if server.trim().is_empty() {
        return (None, "系统代理未配置地址".into());
    }
    // 形如 "http=1.2.3.4:8080;https=1.2.3.4:8080" 时优先取 https
    let picked = if server.contains('=') {
        let mut chosen = None;
        for part in server.split(';') {
            let (scheme, addr) = part.split_once('=').unwrap_or(("", part));
            if scheme.eq_ignore_ascii_case("https") {
                chosen = Some(addr.to_string());
                break;
            }
            if chosen.is_none() && scheme.eq_ignore_ascii_case("http") {
                chosen = Some(addr.to_string());
            }
        }
        chosen.unwrap_or_default()
    } else {
        server
    };
    let addr = picked.trim().to_string();
    if addr.is_empty() {
        return (None, "系统代理未配置地址".into());
    }
    match normalize_proxy_url(&addr) {
        Ok(u) => (Some(u), "使用系统代理".into()),
        Err(e) => (None, e.to_string()),
    }
}

#[cfg(not(windows))]
pub fn system_proxy() -> (Option<String>, String) {
    (None, "当前系统不支持读取系统代理".into())
}

/// 计算实际生效的代理。
pub fn resolve(cfg: &Config) -> ProxyStatus {
    let s = cfg.proxy_settings();
    if !s.enabled {
        return ProxyStatus {
            enabled: false,
            url: s.url,
            effective: None,
            source: "none".into(),
            message: "直连".into(),
        };
    }
    if !s.url.is_empty() {
        return match normalize_proxy_url(&s.url) {
            Ok(u) => ProxyStatus {
                enabled: true,
                url: s.url,
                effective: Some(u),
                source: "manual".into(),
                message: "使用自定义代理".into(),
            },
            Err(e) => ProxyStatus {
                enabled: true,
                url: s.url,
                effective: None,
                source: "none".into(),
                message: e.to_string(),
            },
        };
    }
    let (addr, msg) = system_proxy();
    ProxyStatus {
        enabled: true,
        url: s.url,
        effective: addr,
        source: if msg == "使用系统代理" { "system".into() } else { "none".into() },
        message: msg,
    }
}

/// 给 reqwest 客户端构建器套上代理（未启用时原样返回）。
pub fn apply(
    builder: reqwest::ClientBuilder,
    cfg: &Config,
) -> reqwest::ClientBuilder {
    match resolve(cfg).effective {
        Some(url) => match reqwest::Proxy::all(&url) {
            Ok(p) => builder.proxy(p),
            Err(_) => builder,
        },
        None => builder,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_host_port() {
        assert_eq!(normalize_proxy_url("127.0.0.1:7890").unwrap(), "http://127.0.0.1:7890");
        assert_eq!(
            normalize_proxy_url("http://10.0.0.1:8080").unwrap(),
            "http://10.0.0.1:8080"
        );
        assert_eq!(
            normalize_proxy_url("socks5://127.0.0.1:1080").unwrap(),
            "socks5://127.0.0.1:1080"
        );
    }

    #[test]
    fn rejects_missing_port() {
        assert!(normalize_proxy_url("127.0.0.1").is_err());
        assert!(normalize_proxy_url("").is_err());
        assert!(normalize_proxy_url(":8080").is_err());
    }
}
