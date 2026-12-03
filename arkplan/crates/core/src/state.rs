use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    NotStarted,
    Launching,
    WaitingLogin,
    /// 有本地凭证但尚未通过只读探针校验（不对外宣称 ready）
    Unverified,
    Ready,
    Expired,
    Failed,
}

impl Status {
    pub fn as_str(&self) -> &'static str {
        match self {
            Status::NotStarted => "not_started",
            Status::Launching => "launching",
            Status::WaitingLogin => "waiting_login",
            Status::Unverified => "unverified",
            Status::Ready => "ready",
            Status::Expired => "expired",
            Status::Failed => "failed",
        }
    }
}
