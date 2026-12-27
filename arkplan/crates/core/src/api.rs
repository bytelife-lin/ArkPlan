use crate::auth::AuthContext;
use crate::error::{CoreError, Result};
use serde_json::Value;
use std::time::Duration;

/// 统一 Ark TOP 接口客户端。
/// URL 规则（已实证）：/api/top/ark/{region}/2024-01-01/{Action}
pub struct ArkClient {
    http: reqwest::Client,
    region: String,
}

impl ArkClient {
    pub fn new(region: &str) -> Self {
        Self::with_proxy(region, None)
    }

    /// 按用户代理设置构建客户端；`proxy` 为已解析的地址（None 表示直连）。
    pub fn with_proxy(region: &str, proxy: Option<&str>) -> Self {
        let mut builder = reqwest::Client::builder().timeout(Duration::from_secs(25));
        if let Some(url) = proxy {
            if let Ok(p) = reqwest::Proxy::all(url) {
                builder = builder.proxy(p);
            }
        }
        let http = builder.build().expect("构建 HTTP 客户端失败");
        Self {
            http,
            region: region.to_string(),
        }
    }

    pub fn set_proxy(&mut self, proxy: Option<&str>) {
        *self = Self::with_proxy(&self.region, proxy);
    }

    pub async fn call(&self, action: &str, body: Value, auth: &AuthContext) -> Result<Value> {
        let url = format!(
            "https://console.volcengine.com/api/top/ark/{}/2024-01-01/{}?",
            self.region, action
        );

        let resp = self
            .http
            .post(&url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/plain, */*")
            .header("Accept-Language", "zh")
            .header("X-Csrf-Token", &auth.csrf)
            .header("Cookie", &auth.cookie_header)
            .body(body.to_string())
            .send()
            .await?;

        let status = resp.status();
        let text = resp.text().await?;
        classify_response(status.as_u16(), &text)
    }

    /// GET 控制台页面 HTML（用于读取 SSR 注入的数据，如订阅到期时间）。
    pub async fn get_page(&self, url: &str, auth: &AuthContext) -> Result<String> {
        let resp = self
            .http
            .get(url)
            .header("Accept", "text/html,application/xhtml+xml")
            .header("Accept-Language", "zh")
            .header("Cookie", &auth.cookie_header)
            .send()
            .await?;
        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            return Err(CoreError::Network(format!(
                "页面请求失败 HTTP {}",
                status.as_u16()
            )));
        }
        Ok(text)
    }

    pub fn region(&self) -> &str {
        &self.region
    }
}

/// 把一次 HTTP 响应转换成业务结果。
/// 只有明确的会话无效错误才会返回 `AuthRequired`；CSRF 类返回 `AuthExpired`（可重试）。
/// 5xx / 429 / 网络异常 / JSON 解析失败一律当普通错误，绝不能据此登出。
pub fn classify_response(status: u16, text: &str) -> Result<Value> {
    // 401/403 要区分「会话失效」与「CSRF 需要轮换」：后者重取即可，不该登出
    if status == 401 || status == 403 {
        if let Ok(j) = serde_json::from_str::<Value>(text) {
            if let Some(err) = j.pointer("/ResponseMetadata/Error") {
                let code = err.get("Code").and_then(|c| c.as_str()).unwrap_or("");
                let message = err.get("Message").and_then(|m| m.as_str()).unwrap_or("");
                if let Some(classified) = classify(code, message) {
                    return Err(classified);
                }
            }
        }
        // 无结构化错误：403 通常是 CSRF 校验失败（可重试），401 视为会话失效
        return Err(if status == 403 {
            CoreError::AuthExpired("（HTTP 403，无错误详情）".into())
        } else {
            CoreError::AuthRequired("（HTTP 401，无错误详情）".into())
        });
    }

    // 5xx / 429 等一律按普通错误处理，绝不判断为登录失效
    if !(200..300).contains(&status) {
        return Err(CoreError::Network(format!(
            "接口返回 HTTP {}：{}",
            status,
            truncate(text, 200)
        )));
    }

    let json: Value = serde_json::from_str(text).map_err(|e| CoreError::Api {
        code: "InvalidJSON".into(),
        message: format!("响应不是合法 JSON: {e}; 原文前 200 字: {}", truncate(text, 200)),
    })?;

    // 业务错误也可能是 HTTP 200，必须检查外壳
    if let Some(err) = json.get("ResponseMetadata").and_then(|m| m.get("Error")) {
        let code = err.get("Code").and_then(|c| c.as_str()).unwrap_or("Unknown");
        let message = err.get("Message").and_then(|m| m.as_str()).unwrap_or("");
        if let Some(classified) = classify(code, message) {
            return Err(classified);
        }
        return Err(CoreError::Api {
            code: code.to_string(),
            message: message.to_string(),
        });
    }

    Ok(json)
}

/// 把错误码/文案映射到登录态相关的错误类型。
/// - `AuthExpired`（CSRF 类）：只需重取凭证后重试，**不应登出**
/// - `AuthRequired`（会话类）：明确的会话无效
pub fn classify(code: &str, message: &str) -> Option<CoreError> {
    let detail = if code.is_empty() && message.is_empty() {
        String::new()
    } else {
        format!("（接口错误 {code}: {message}）")
    };
    if is_csrf_error(code, message) {
        return Some(CoreError::AuthExpired(detail));
    }
    if is_session_invalid(code, message) {
        return Some(CoreError::AuthRequired(detail));
    }
    None
}

/// CSRF 校验失败：csrfToken 与 Cookie 不匹配或已轮换，重取即可恢复。
pub fn is_csrf_error(code: &str, message: &str) -> bool {
    let c = code.to_ascii_lowercase();
    let m = message.to_ascii_lowercase();
    c.contains("csrf") || m.contains("csrf")
}

/// 明确的会话失效：必须重新登录。限流、5xx、网络错误、权限不足都不在此列。
/// 注意不要收录 `UnauthorizedOperation` 这类「无权限」错误，否则会把正常业务失败误判为登出。
pub fn is_session_invalid(code: &str, message: &str) -> bool {
    const CODE_MARKERS: [&str; 8] = [
        "authfailure",
        "invalidcredential",
        "invalidtoken",
        "tokenexpired",
        "sessionexpired",
        "notlogin",
        "loginrequired",
        "userlogout",
    ];
    const MSG_MARKERS: [&str; 6] = [
        "未登录",
        "请登录",
        "登录已过期",
        "登录失效",
        "not logged in",
        "login required",
    ];

    let c = code.to_ascii_lowercase();
    if CODE_MARKERS.iter().any(|m| c.contains(m)) {
        return true;
    }
    let m = message.to_ascii_lowercase();
    MSG_MARKERS.iter().any(|k| m.contains(k))
}

/// 兼容旧调用：任一登录态相关错误
pub fn is_credential_error(code: &str, message: &str) -> bool {
    classify(code, message).is_some()
}

#[cfg(test)]
mod tests {
    use super::{classify, classify_response, is_credential_error};
    use crate::error::CoreError;

    #[test]
    fn csrf_errors_are_retryable_not_logout() {
        for code in ["InvalidCSRFToken", "CSRFTokenInvalid", "CsrfExpired"] {
            assert!(matches!(classify(code, ""), Some(CoreError::AuthExpired(_))), "{code}");
        }
        assert!(matches!(
            classify("Unknown", "CSRF token verification failed"),
            Some(CoreError::AuthExpired(_))
        ));
        // HTTP 403 且无结构化错误：按 CSRF 处理（可重试），不登出
        assert!(matches!(classify_response(403, ""), Err(CoreError::AuthExpired(_))));
        let body = r#"{"ResponseMetadata":{"Error":{"Code":"InvalidCSRFToken","Message":"invalid csrf token"}}}"#;
        match classify_response(403, body) {
            Err(CoreError::AuthExpired(detail)) => {
                // 原始错误码与消息必须保留，便于 auth.log 定位
                assert!(detail.contains("InvalidCSRFToken"), "{detail}");
                assert!(detail.contains("invalid csrf token"), "{detail}");
            }
            other => panic!("403 + CSRF 应映射为 AuthExpired，实际: {other:?}"),
        }
    }

    #[test]
    fn detects_credential_failures() {
        for code in [
            "AuthFailure",
            "InvalidCredential",
            "InvalidToken",
            "TokenExpired",
            "SessionExpired",
            "UserNotLogin",
        ] {
            assert!(matches!(classify(code, ""), Some(CoreError::AuthRequired(_))), "{code} 应判定为会话失效");
            assert!(is_credential_error(code, ""));
        }
        assert!(classify("Unknown", "您尚未登录，请先登录").is_some());
        // HTTP 401 无结构化错误：按会话失效处理
        assert!(matches!(classify_response(401, ""), Err(CoreError::AuthRequired(_))));
    }

    #[test]
    fn temporary_failures_never_look_like_logout() {
        // 5xx / 429 / 超时 / 空响应 / 非法 JSON 都不能被当成凭证失效
        for status in [429u16, 500, 502, 503, 504] {
            match classify_response(status, "busy") {
                Err(e) => assert!(!e.is_auth(), "HTTP {status} 不应判为登录失效"),
                Ok(_) => panic!("HTTP {status} 应返回错误"),
            }
        }
        let throttling = r#"{"ResponseMetadata":{"Error":{"Code":"Throttling","Message":"请求过于频繁"}}}"#;
        match classify_response(200, throttling) {
            Err(CoreError::Api { ref code, .. }) => assert_eq!(code, "Throttling"),
            other => panic!("限流应映射为普通业务错误，实际: {other:?}"),
        }
        match classify_response(200, "<html>oops</html>") {
            Err(CoreError::Api { ref code, .. }) => assert_eq!(code, "InvalidJSON"),
            other => panic!("非法 JSON 应为 Api 错误，实际: {other:?}"),
        }
        match classify_response(200, "") {
            Err(e) => assert!(!e.is_auth()),
            Ok(_) => panic!("空响应应返回错误"),
        }
    }

    #[test]
    fn normal_response_is_ok() {
        let body = r#"{"Result":{"PlanType":"Pro"}}"#;
        let v = classify_response(200, body).expect("正常响应应成功");
        assert_eq!(v.pointer("/Result/PlanType").and_then(|x| x.as_str()), Some("Pro"));
    }

    #[test]
    fn ignores_other_errors() {
        for code in [
            "Throttling",
            "InternalError",
            "ServiceUnavailable",
            "InvalidParameter",
            // 权限不足 ≠ 登录失效
            "UnauthorizedOperation",
            "AccessDenied",
        ] {
            assert!(!is_credential_error(code, "服务繁忙，请稍后重试"), "{code} 不应判定为凭证失效");
        }
        assert!(!is_credential_error("NetworkError", "connection reset by peer"));
        assert!(!is_credential_error("InvalidJSON", "响应不是合法 JSON"));
    }
}

fn truncate(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}
