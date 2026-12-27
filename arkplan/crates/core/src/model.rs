use serde::{Deserialize, Serialize};

/// ListAgentPlanLatestModel 的返回项：接口为 PascalCase，序列化给界面时保持 snake_case。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all(deserialize = "PascalCase"), default)]
pub struct LatestModel {
    pub model_id: String,
    pub model_name: String,
    pub output_name: String,
    pub enabled: bool,
    pub description: String,
    pub enabled_thinking: bool,
    pub load: Option<ModelLoad>,
    pub model_capability: Option<ModelCapability>,
    /// 展示别名（点号写法，如 glm-5.3-flash），由 ModelName/OutputName 转换得到。
    #[serde(skip_deserializing)]
    pub display_name: String,
    /// 美化展示名（如 DeepSeek-V4.1-Flash），由别名分段后品牌名/首字母大写得到。
    #[serde(skip_deserializing)]
    pub pretty_name: String,
    /// 文档抵扣系数（个人版口径）；未收录/不适用时为空。
    #[serde(skip_deserializing)]
    pub credit: Option<crate::credits::DocCredit>,
    /// 系数说明：未收录、按实际调度模型计费等。
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub credit_note: Option<String>,
}

impl LatestModel {
    /// 计算展示别名（对齐官方网页 VirtualModelID）：优先 ModelName，其次 OutputName，最后 ModelId；
    /// 再把「数字-数字」段的短横线换成点号，并去掉尾部版本号（6 位日期戳及可选 -ga）。
    pub fn alias_name(&self) -> String {
        let base = if self.model_name.is_empty() {
            if self.output_name.is_empty() {
                &self.model_id
            } else {
                &self.output_name
            }
        } else {
            &self.model_name
        };
        strip_version(&dot_alias(base))
    }

    /// 补全个别模型过短的简介（接口对 doubao-seed-evolving 仅返回 "evolving"）。
    pub fn fill_description(&mut self) {
        if self.description.trim().len() <= 12 {
            if let Some(d) = description_override(&self.model_id) {
                self.description = d.to_string();
            }
        }
    }

    /// 美化展示名：别名分段后品牌名/首字母大写，如 DeepSeek-V4.1-Flash。
    pub fn pretty_name(&self) -> String {
        self.alias_name()
            .split('-')
            .map(title_case)
            .collect::<Vec<_>>()
            .join("-")
    }
}

/// `doubao-seed-2-1-pro` → `doubao-seed-2.1-pro`（只转换「数字-数字」段）。
pub(crate) fn dot_alias(s: &str) -> String {
    let b: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        out.push(b[i]);
        if i + 2 < b.len() && b[i].is_ascii_digit() && b[i + 1] == '-' && b[i + 2].is_ascii_digit() {
            out.push('.');
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

/// 去掉尾部版本号：`kimi-k3.1-pro-261024` → `kimi-k3.1-pro`、
/// `deepseek-v4-pro-ga-260813` → `deepseek-v4-pro`。
pub(crate) fn strip_version(s: &str) -> String {
    let mut out = s.to_string();
    if let Some(idx) = rfind_sep(&out) {
        let tail = &out[idx + 1..];
        if tail.len() == 6 && tail.chars().all(|c| c.is_ascii_digit()) {
            out.truncate(idx);
        }
    }
    if let Some(idx) = rfind_sep(&out) {
        if &out[idx + 1..] == "ga" {
            out.truncate(idx);
        }
    }
    out
}

fn rfind_sep(s: &str) -> Option<usize> {
    s.rfind(|c| c == '-' || c == '.')
}

/// 分段首字母大写，品牌名用官方写法。
fn title_case(seg: &str) -> String {
    if let Some(b) = brand_of(seg) {
        return b.to_string();
    }
    let mut out = String::with_capacity(seg.len());
    let mut first = true;
    for c in seg.chars() {
        if first && c.is_ascii_alphabetic() {
            out.push(c.to_ascii_uppercase());
            first = false;
        } else {
            out.push(c);
        }
    }
    out
}

fn brand_of(seg: &str) -> Option<&'static str> {
    match seg {
        "doubao" => Some("Doubao"),
        "deepseek" => Some("DeepSeek"),
        "kimi" => Some("Kimi"),
        "glm" => Some("GLM"),
        "auto" => Some("Auto"),
        _ => None,
    }
}

/// 个别模型的 Description 在 ListAgentPlanLatestModel 里异常过短，
/// 官方完整简介来自前端硬编码，这里本地兜底。
fn description_override(model_id: &str) -> Option<&'static str> {
    match model_id {
        "doubao-seed-evolving-latest-version" => Some(
            "Doubao-Seed-Evolving 面向 Coding 与 Agent 场景，持续周级升级，以统一模型 ID 提供最新能力。支持 1M 超长上下文，具备复杂任务编排、长程规划、代码生成与工具调用能力",
        ),
        _ => None,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all(deserialize = "PascalCase"), default)]
pub struct ModelLoad {
    pub status: i64,
    pub level: i64,
    pub score: f64,
    pub coverage: f64,
    pub updated_at: i64,
    pub source: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all(deserialize = "PascalCase"), default)]
pub struct ModelCapability {
    pub input_modalities: Vec<String>,
    pub output_modalities: Vec<String>,
    pub context_window: u64,
    pub max_input_tokens: u64,
    pub max_completion_tokens: u64,
}

/// 归一化后的 AFP 窗口（供界面直接渲染）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowUsage {
    pub key: String,
    pub label: String,
    pub quota: f64,
    pub used: f64,
    pub remaining: f64,
    pub ratio: f64,
    /// 毫秒时间戳；-1 表示无
    pub reset_at: f64,
    pub subscribe_at: f64,
    /// 该窗口是否已启用（SubscribeTime != -1）
    pub active: bool,
}

/// Agent Plan 订阅信息（读取自控制台订阅页的 SSR 数据）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SubscriptionInfo {
    pub plan_type: String,
    /// Running / Expired 等
    pub status: String,
    /// 订阅开始 / 到期时间（毫秒时间戳）
    pub start_at: Option<i64>,
    pub end_at: Option<i64>,
    /// 计费周期，如 monthly
    pub period: String,
    pub auto_renew: bool,
}

/// 模型引用（ID 三元组，避免界面自己拼）。
#[derive(Debug, Clone, Serialize)]
pub struct ModelRef {
    pub model_id: String,
    pub output_name: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UsageView {
    pub plan_type: String,
    pub account: String,
    pub region: String,
    pub windows: Vec<WindowUsage>,
    pub has_reward: bool,
    /// 超过阈值的窗口（key, 比例, 阈值）。由 core 计算快照时填充。
    #[serde(default)]
    pub alerts: Vec<UsageAlert>,
}

/// 一次阈值判断的结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageAlert {
    pub key: String,
    pub label: String,
    pub ratio: f64,
    pub threshold: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Preflight {
    pub current: Option<ModelRef>,
    pub target: ModelRef,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ApplyOutcome {
    pub request_id: Option<String>,
    pub from: Option<ModelRef>,
    pub to: ModelRef,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerifyOutcome {
    /// pending | effective | not_effective
    pub state: String,
    pub current: Option<ModelRef>,
    pub elapsed_secs: u64,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct StatusView {
    pub status: String,
    pub message: String,
    pub account: String,
    pub plan_type: Option<String>,
    pub region: String,
    pub browser_port: Option<u16>,
    /// 用量告警阈值快照（key → 比例），供设置面板回填
    pub usage_thresholds: std::collections::BTreeMap<String, f64>,
    pub can_write: bool,
}
