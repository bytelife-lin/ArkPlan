use serde::Serialize;

/// 统一错误模型：GUI 只消费 `Display`，CLI 未来可直接映射退出码。
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    /// 明确的会话无效。括号内保留接口原始错误码与消息，便于日志追溯。
    #[error("需要登录：请在打开的浏览器窗口中完成火山引擎登录{0}")]
    AuthRequired(String),

    /// CSRF / 凭证需要轮换（重试即可，不应登出）。括号内保留接口原始错误码与消息。
    /// 文案不能引导用户「重新登录」：这类错误按设计保留登录态，界面上要与之一致。
    #[error("凭证校验未通过（CSRF 需轮换，已尝试自动刷新），登录信息已保留，请稍后重试{0}")]
    AuthExpired(String),

    #[error("接口业务错误 {code}: {message}")]
    Api { code: String, message: String },

    #[error("网络错误: {0}")]
    Network(String),

    #[error("浏览器/CDP 错误: {0}")]
    Browser(String),

    /// 可重试的临时故障：刷新凭证失败、后台未启动浏览器等。
    /// 绝不能据此删除本地凭证或登出。
    #[error("临时错误: {0}")]
    Temp(String),

    #[error("未找到 Chrome 或 Edge，请先安装或使用 --chrome 指定路径")]
    BrowserNotFound,

    #[error("{0}")]
    Other(String),
}

impl CoreError {
    pub fn is_auth(&self) -> bool {
        matches!(self, CoreError::AuthRequired(_) | CoreError::AuthExpired(_))
    }

    /// 明确的会话失效：只有这种错误才允许删除本地凭证并降级。
    pub fn is_session_invalid(&self) -> bool {
        matches!(self, CoreError::AuthRequired(_))
    }

    /// CSRF / 凭证需要轮换：重取后重试即可，绝不能降级。
    pub fn is_csrf(&self) -> bool {
        matches!(self, CoreError::AuthExpired(_))
    }

    /// 临时故障（网络/限流/CDP/刷新失败）：保留凭证，只提示。
    pub fn is_temp(&self) -> bool {
        matches!(self, CoreError::Temp(_) | CoreError::Network(_) | CoreError::Browser(_))
    }
}

/// 降级判定：必须「重取凭证成功」且「第二次仍明确会话无效」才允许删除本地凭证。
/// 裸 401（无结构化错误）同样要满足两次独立失败；中间刷新失败或其它错误一律不降级。
pub fn should_degrade(refresh_ok: bool, second: Option<&CoreError>) -> bool {
    refresh_ok && second.map(|e| e.is_session_invalid()).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bare_401() -> CoreError {
        CoreError::AuthRequired("（HTTP 401，无错误详情）".into())
    }

    #[test]
    fn bare_401_requires_two_independent_failures() {
        // 只有第一次 401：不允许降级
        assert!(!should_degrade(false, Some(&bare_401())));
        assert!(!should_degrade(true, None));
        // 复核时遇到临时故障/CSRF：不降级
        assert!(!should_degrade(true, Some(&CoreError::Temp("CDP 不可用".into()))));
        assert!(!should_degrade(true, Some(&CoreError::AuthExpired("InvalidCSRFToken".into()))));
        // 重取凭证后第二次仍是明确会话无效：允许降级
        assert!(should_degrade(true, Some(&bare_401())));
    }
}

impl Serialize for CoreError {
    fn serialize<S>(&self, s: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        s.serialize_str(&self.to_string())
    }
}

impl From<reqwest::Error> for CoreError {
    fn from(e: reqwest::Error) -> Self {
        CoreError::Network(e.to_string())
    }
}

impl From<std::io::Error> for CoreError {
    fn from(e: std::io::Error) -> Self {
        CoreError::Other(e.to_string())
    }
}

impl From<serde_json::Error> for CoreError {
    fn from(e: serde_json::Error) -> Self {
        CoreError::Other(format!("JSON 解析失败: {e}"))
    }
}

pub type Result<T> = std::result::Result<T, CoreError>;
