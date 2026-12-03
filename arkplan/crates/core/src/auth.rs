use crate::cdp::Cookie;
use crate::error::{CoreError, Result};
use std::time::Instant;

/// 一次抓取得到的鉴权上下文。Cookie 只保存在内存中。
#[derive(Clone)]
pub struct AuthContext {
    pub cookie_header: String,
    pub csrf: String,
    pub account_id: Option<String>,
    captured_at: Instant,
    /// 来自本地加密存储：可能没有受控浏览器，不能靠重读 Cookie 刷新
    pub persisted: bool,
}

/// 手写 Debug：禁止把 Cookie / CSRF 明文写进日志或 panic 信息。
impl std::fmt::Debug for AuthContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthContext")
            .field("account", &self.account_id)
            .field("cookie_len", &self.cookie_header.len())
            .field("csrf_len", &self.csrf.len())
            .field("persisted", &self.persisted)
            .finish()
    }
}

impl AuthContext {
    /// 从 CDP 返回的 Cookie 列表组装鉴权头。
    /// 关键点：`X-Csrf-Token` 的值必须等于 Cookie 中的 `csrfToken`（已实证）。
    pub fn from_cookies(cookies: &[Cookie]) -> Result<Self> {
        let mut pairs: Vec<(String, String)> = Vec::new();
        let mut csrf: Option<String> = None;
        let mut account_id: Option<String> = None;

        for c in cookies {
            if !is_volcengine_domain(&c.domain) || c.name.is_empty() {
                continue;
            }
            // 设计约定：是否过期以服务端判定为准，本地不解析 Expires
            if c.name == "csrfToken" {
                csrf = Some(c.value.clone());
            }
            if c.name == "AccountID" {
                account_id = Some(c.value.clone());
            }
            // 同名 Cookie（不同 domain/path）只保留最后一个：避免请求头出现重复字段
            if let Some(p) = pairs.iter_mut().find(|(n, _)| *n == c.name) {
                p.1 = c.value.clone();
            } else {
                pairs.push((c.name.clone(), c.value.clone()));
            }
        }

        let csrf =
            csrf.ok_or_else(|| CoreError::AuthRequired("（浏览器 Cookie 中没有 csrfToken）".into()))?;
        let cookie_header = pairs
            .into_iter()
            .map(|(n, v)| format!("{n}={v}"))
            .collect::<Vec<_>>()
            .join("; ");
        Ok(Self {
            cookie_header,
            csrf,
            account_id,
            captured_at: Instant::now(),
            persisted: false,
        })
    }

    /// 从本地加密存储恢复（不依赖浏览器）。
    pub fn from_stored(cookie_header: String, csrf: String, account_id: Option<String>) -> Self {
        Self {
            cookie_header,
            csrf,
            account_id,
            captured_at: Instant::now(),
            persisted: true,
        }
    }

    /// 软过期：10 分钟后强制重读，但不阻断当前请求。
    pub fn is_fresh(&self) -> bool {
        self.captured_at.elapsed().as_secs() < 600
    }

    pub fn masked_account(&self) -> String {
        match &self.account_id {
            Some(id) => {
                // 按字符切分，避免多字节 UTF-8 在字节索引处 panic
                let chars: Vec<char> = id.chars().collect();
                if chars.len() > 6 {
                    let head: String = chars[..3].iter().collect();
                    let tail: String = chars[chars.len() - 3..].iter().collect();
                    format!("{head}****{tail}")
                } else {
                    id.clone()
                }
            }
            None => "-".to_string(),
        }
    }
}

fn is_volcengine_domain(domain: &str) -> bool {
    let d = domain.trim_start_matches('.');
    d == "volcengine.com" || d.ends_with(".volcengine.com")
}
