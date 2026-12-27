//! AFP 抵扣系数：从官方「个人版」文档抓取并解析为模型 → 输入/输出系数。
//!
//! 官方业务接口（ListAgentPlanLatestModel 等）不返回系数，唯一来源是文档页。
//! 数据源优先级：
//! 1. 公开内容 JSON（需 docId，docId 随发布变化，不写死）；
//! 2. 文档页 SSR HTML（无需 docId，始终可用）。
//!
//! 解析结果缓存 24 小时到 `%LOCALAPPDATA%\ArkPlanTool\credits.json`；
//! 抓取失败时退回旧缓存（标记 stale），绝不阻塞主功能。

use crate::config::Config;
use crate::error::{CoreError, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// 个人版套餐内 AFP 抵扣规则（企业版系数不同，不得混用）
const PAGE_URL: &str = "https://console.volcengine.com/ark/region:cn-beijing/docs/agent-plan-personal-afp-credits-billing-rules";

fn page_url() -> String {
    // 便于离线/故障演练时覆盖（默认官方个人版页面）
    std::env::var("ARKPLAN_CREDITS_PAGE").unwrap_or_else(|_| PAGE_URL.to_string())
}
const DOC_JSON_BASE: &str =
    "https://exp-vod.ark.cn-beijing.volces.com/public/ark_doc/ve.zh/content/documents";
/// 缓存有效期
pub const TTL_MS: i64 = 24 * 60 * 60 * 1000;
const FETCH_TIMEOUT_SECS: u64 = 8;

/// 单个方向的抵扣系数：`base` 为「输入不含音频」，`audio` 为「输入包含音频」时的值。
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct CreditPair {
    pub base: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio: Option<f64>,
}

/// 文档表格中的一行（已解析）。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DocCredit {
    /// 文档展示名（原样，含括号别名/状态后缀）
    pub doc_name: String,
    /// 归一化后的匹配键（小写、去别名/版本号/状态后缀）
    pub key: String,
    pub category: String,
    pub input: CreditPair,
    pub output: CreditPair,
    /// 「限时折扣」的原系数（输入=输出时才有意义）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original: Option<f64>,
    pub promo: bool,
}

/// 本地缓存文件结构。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CreditsCache {
    /// 抓取成功时间（毫秒时间戳）
    pub fetched_at: i64,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    /// 内容 JSON 的 docId（仅作为下次优先尝试的线索）
    pub doc_id: Option<String>,
    /// 表格文本哈希（变更检测）
    pub table_hash: String,
    pub source: String,
    pub entries: Vec<DocCredit>,
}

/// 给界面/CLI 的元信息。
#[derive(Debug, Clone, Serialize, Default)]
pub struct CreditsMeta {
    pub updated_at: i64,
    /// true = 本次用了过期缓存（网络失败或缓存超过 24h 且刷新失败）
    pub stale: bool,
    pub model_count: usize,
    pub source: String,
}

pub fn cache_path(cfg: &Config) -> PathBuf {
    cfg.data_dir.join("credits.json")
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn read_cache(cfg: &Config) -> Option<CreditsCache> {
    let raw = std::fs::read(cache_path(cfg)).ok()?;
    serde_json::from_slice::<CreditsCache>(&raw).ok().filter(|c| !c.entries.is_empty())
}

fn write_cache(cfg: &Config, c: &CreditsCache) {
    if let Ok(raw) = serde_json::to_vec_pretty(c) {
        let _ = crate::config::write_atomic(&cache_path(cfg), &raw);
    }
}

/// 读取系数表：优先 24h 内缓存；允许联网时尝试刷新。
/// 返回 `(缓存内容, 是否过期/降级)`。
pub async fn load(cfg: &Config, allow_fetch: bool) -> Result<(CreditsCache, bool)> {
    let cached = read_cache(cfg);
    let now = now_ms();
    if let Some(c) = &cached {
        if now - c.fetched_at < TTL_MS {
            return Ok((c.clone(), false));
        }
    }
    if !allow_fetch {
        return match cached {
            Some(c) => Ok((c, true)),
            None => Err(CoreError::Other("抵扣系数尚无缓存".into())),
        };
    }
    match fetch(cfg, cached.as_ref()).await {
        Ok(c) => {
            write_cache(cfg, &c);
            Ok((c, false))
        }
        Err(e) => match cached {
            Some(c) => Ok((c, true)),
            None => Err(e),
        },
    }
}

async fn fetch(cfg: &Config, old: Option<&CreditsCache>) -> Result<CreditsCache> {
    let client = crate::proxy::apply(reqwest::Client::builder(), cfg)
        .timeout(Duration::from_secs(FETCH_TIMEOUT_SECS))
        .user_agent("ArkPlan/0.1 (+credits)")
        .build()
        .map_err(|e| CoreError::Network(e.to_string()))?;

    // 1) 优先内容 JSON：先用上次记录的 docId 试探（docId 变化时自动退化）
    if let Some(id) = old.and_then(|c| c.doc_id.clone()) {
        if let Ok(mut c) = fetch_json(&client, &id).await {
            if let Some(o) = old {
                c.etag = o.etag.clone();
                c.last_modified = o.last_modified.clone();
            }
            return Ok(c);
        }
    }

    // 2) 文档页 HTML（带 If-None-Match 做变更检测）
    let mut req = client.get(page_url());
    if let Some(etag) = old.and_then(|c| c.etag.clone()) {
        req = req.header(reqwest::header::IF_NONE_MATCH, etag);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| CoreError::Network(format!("抓取抵扣系数文档失败: {e}")))?;

    if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
        if let Some(c) = old {
            let mut fresh = c.clone();
            fresh.fetched_at = now_ms();
            return Ok(fresh);
        }
    }
    if !resp.status().is_success() {
        return Err(CoreError::Network(format!(
            "抓取抵扣系数文档失败: HTTP {}",
            resp.status()
        )));
    }
    let etag = resp
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let last_modified = resp
        .headers()
        .get(reqwest::header::LAST_MODIFIED)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let html = resp
        .text()
        .await
        .map_err(|e| CoreError::Network(format!("读取抵扣系数文档失败: {e}")))?;

    // 2a) 页面若暴露了内容 JSON 的 docId，优先走结构化内容
    if let Some(id) = extract_doc_id(&html) {
        if let Ok(mut c) = fetch_json(&client, &id).await {
            c.etag = etag;
            c.last_modified = last_modified;
            return Ok(c);
        }
    }

    // 2b) 直接解析 SSR HTML
    let entries = parse_table(&html).ok_or_else(|| {
        CoreError::Other("抵扣系数文档中未找到「输入/输出抵扣系数」表格，可能已改版".into())
    })?;
    Ok(CreditsCache {
        fetched_at: now_ms(),
        etag,
        last_modified,
        doc_id: None,
        table_hash: table_hash(&entries),
        source: "html".into(),
        entries,
    })
}

async fn fetch_json(client: &reqwest::Client, doc_id: &str) -> Result<CreditsCache> {
    let url = format!("{DOC_JSON_BASE}/{doc_id}.json");
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| CoreError::Network(e.to_string()))?;
    if !resp.status().is_success() {
        return Err(CoreError::Network(format!("HTTP {}", resp.status())));
    }
    let v: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| CoreError::Network(e.to_string()))?;
    let html = v
        .get("html")
        .and_then(|x| x.as_str())
        .ok_or_else(|| CoreError::Other("内容 JSON 缺少 html 字段".into()))?;
    let entries = parse_table(html)
        .ok_or_else(|| CoreError::Other("内容 JSON 中未找到抵扣系数表".into()))?;
    Ok(CreditsCache {
        fetched_at: now_ms(),
        etag: None,
        last_modified: None,
        doc_id: Some(doc_id.to_string()),
        table_hash: table_hash(&entries),
        source: "json".into(),
        entries,
    })
}

fn extract_doc_id(html: &str) -> Option<String> {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"documents/([0-9a-f]{8,})\.json").unwrap());
    re.captures(html).map(|c| c[1].to_string())
}

fn table_hash(entries: &[DocCredit]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for e in entries {
        for b in format!(
            "{}|{}|{}|{}|{}|{}|{};",
            e.doc_name,
            e.key,
            e.category,
            e.input.base,
            e.input.audio.map(|x| x.to_string()).unwrap_or_default(),
            e.output.base,
            e.output.audio.map(|x| x.to_string()).unwrap_or_default()
        )
        .bytes()
        {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    }
    format!("{h:016x}")
}

/* ---------------- HTML 解析 ---------------- */

fn re_table() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"(?is)<table\b.*?</table>").unwrap())
}
fn re_row() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"(?is)<tr\b[^>]*>(.*?)</tr>").unwrap())
}
fn re_cell() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"(?is)<t[dh]\b[^>]*>(.*?)</t[dh]>").unwrap())
}
fn re_li() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"(?is)<li\b[^>]*>(.*?)</li>").unwrap())
}
fn re_tag() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"(?is)<[^>]+>").unwrap())
}
fn re_br() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"(?i)<br\s*/?>").unwrap())
}
fn re_num() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"([0-9]+(?:\.[0-9]+)?)").unwrap())
}
fn re_original() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"原抵扣系数[：:]\s*([0-9]+(?:\.[0-9]+)?)").unwrap()
    })
}

fn strip_tags(s: &str) -> String {
    // <br> 表示换行：先替换为空格，避免 <br> 两侧文本粘连
    // （如模型名单元格「deepseek-v4.1-flash-1214<br><span>…更新说明…</span>」）
    let with_breaks = re_br().replace_all(s, " ");
    let t = re_tag().replace_all(&with_breaks, "");
    t.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .trim()
        .to_string()
}

fn first_num(s: &str) -> Option<f64> {
    re_num()
        .captures(s)
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<f64>().ok())
}

/// 解析一个系数单元格：单值，或按音频分叉的「不含音频 / 包含音频」两个值。
fn parse_value_cell(raw: &str) -> Option<CreditPair> {
    let text = strip_tags(raw);
    if text.is_empty() || text == "-" || text == "—" {
        return None;
    }
    let mut base: Option<f64> = None;
    let mut audio: Option<f64> = None;
    if raw.contains("<li") {
        for c in re_li().captures_iter(raw) {
            let item = strip_tags(&c[1]);
            if item.contains("不含音频") {
                base = base.or_else(|| first_num(&item));
            } else if item.contains("包含音频") {
                audio = audio.or_else(|| first_num(&item));
            }
        }
    }
    let base = base.or_else(|| first_num(&text))?;
    Some(CreditPair { base, audio })
}

/// 在整页 HTML 中找到「输入抵扣系数 / 输出抵扣系数」表并解析。
pub fn parse_table(html: &str) -> Option<Vec<DocCredit>> {
    for t in re_table().find_iter(html) {
        let table = t.as_str();
        if !(table.contains("输入抵扣系数") && table.contains("输出抵扣系数")) {
            continue;
        }
        let mut out = Vec::new();
        for row in re_row().captures_iter(table) {
            let cells: Vec<&str> = re_cell().captures_iter(&row[1]).map(|c| c.get(1).unwrap().as_str()).collect();
            if cells.len() < 4 {
                continue;
            }
            let category = strip_tags(cells[0]);
            let doc_name = strip_tags(cells[1]);
            if doc_name.is_empty() || doc_name == "模型" || doc_name == "模型名称" {
                continue;
            }
            if category.contains("模型类别") {
                continue;
            }
            let (Some(input), Some(output)) =
                (parse_value_cell(cells[2]), parse_value_cell(cells[3]))
            else {
                continue;
            };
            let raw_text = strip_tags(&format!("{} {}", cells[2], cells[3]));
            let original = re_original()
                .captures(&raw_text)
                .and_then(|c| c.get(1))
                .and_then(|m| m.as_str().parse::<f64>().ok());
            out.push(DocCredit {
                key: canonical(&doc_name),
                doc_name,
                category,
                input,
                output,
                original,
                promo: raw_text.contains("限时折扣"),
            });
        }
        if !out.is_empty() {
            return Some(out);
        }
    }
    None
}

/// 文档展示名 / 接口模型名 → 匹配键。
/// 处理：去括号别名、去中文状态后缀、数字短线转点、去尾部版本号与 `-ga`。
pub fn canonical(name: &str) -> String {
    let plain = strip_tags(name);
    let head = plain.split('(').next().unwrap_or("").trim().to_lowercase();
    let cut = head
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')))
        .unwrap_or(head.len());
    let base = &head[..cut];
    let s = crate::model::strip_version(&crate::model::dot_alias(base));
    strip_short_version(&s)
}

/// 文档里的模型名可能带 4 位日期版本（如 `deepseek-v4.1-flash-1214`），
/// 而接口 ModelId 用 6 位日期戳（`...-261214`）：`strip_version` 只识别 6 位，
/// 这里额外去掉 4 位纯数字尾段，保证文档名与接口别名能对上。
fn strip_short_version(s: &str) -> String {
    let mut out = s.to_string();
    if let Some(idx) = out.rfind(|c| c == '-' || c == '.') {
        let tail = &out[idx + 1..];
        if tail.len() == 4 && tail.chars().all(|c| c.is_ascii_digit()) {
            out.truncate(idx);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const HTML: &str = r#"
    <table class="doc-table"><thead><tr><th>模型类别</th><th>模型</th><th>输入抵扣系数</th><th>输出抵扣系数</th></tr></thead>
    <tbody>
      <tr><td>文本生成（极速）</td><td>doubao-seed-2.0-mini</td>
        <td><ul class="doc-table-list"><li>输入不含音频：0.25</li><li>输入包含音频：2.5</li></ul></td>
        <td><ul class="doc-table-list"><li>输入不含音频：0.25</li><li>输入包含音频：2.5</li></ul></td></tr>
      <tr><td>文本生成（进阶）</td><td>glm-5.3 (glm-latest)</td><td>4.5</td><td>4.5</td></tr>
      <tr><td>文本生成（进阶）</td><td>kimi-k3 即将下线</td><td>10</td><td>10</td></tr>
      <tr><td>文本生成（进阶）</td><td>deepseek-v4.1-flash</td><td>0.875 限时折扣(原抵扣系数：2.5)</td><td>0.875 限时折扣(原抵扣系数：2.5)</td></tr>
    </tbody></table>"#;

    #[test]
    fn parses_audio_alias_suffix_and_promo() {
        let rows = parse_table(HTML).expect("table");
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].key, "doubao-seed-2.0-mini");
        assert_eq!(rows[0].input.base, 0.25);
        assert_eq!(rows[0].input.audio, Some(2.5));
        assert_eq!(rows[1].key, "glm-5.3");
        assert_eq!(rows[1].input.base, 4.5);
        assert_eq!(rows[2].key, "kimi-k3");
        assert_eq!(rows[3].key, "deepseek-v4.1-flash");
        assert_eq!(rows[3].input.base, 0.875);
        assert!(rows[3].promo);
        assert_eq!(rows[3].original, Some(2.5));
    }

    #[test]
    fn canonical_matches_api_output_names() {
        assert_eq!(canonical("doubao-seed-2-1-pro-260915"), "doubao-seed-2.1-pro");
        assert_eq!(canonical("kimi-k3-1-pro-261024"), "kimi-k3.1-pro");
        assert_eq!(canonical("deepseek-v4-pro-ga-260813"), "deepseek-v4-pro");
        assert_eq!(canonical("deepseek-v4-flash-ga-260731"), "deepseek-v4-flash");
        assert_eq!(canonical("kimi-k2-8-preview"), "kimi-k2.8-preview");
        assert_eq!(canonical("glm-5.3 (glm-latest)"), "glm-5.3");
        assert_eq!(canonical("kimi-k3 即将下线"), "kimi-k3");
    }

    #[test]
    fn parses_quote_note_after_br_and_short_date_suffix() {
        // 文档真实结构：模型名后跟 <br> + 更新说明；接口 ModelId 用 6 位日期戳
        const HTML: &str = r#"
        <table class="doc-table"><thead><tr><th>模型类别</th><th>模型</th><th>输入抵扣系数</th><th>输出抵扣系数</th></tr></thead>
        <tbody>
          <tr><td>文本生成（进阶）</td><td>deepseek-v4.1-flash-economy<br /><span class="doc-table-quote">已更新至1214版本</span></td>
            <td>0.6 <code>限时折扣</code><br />(原抵扣系数：2)</td>
            <td>0.6 <code>限时折扣</code><br />(原抵扣系数：2)</td></tr>
          <tr><td>文本生成（进阶）</td><td>deepseek-v4.1-flash-1214<br /><span class="doc-table-quote">deepseek-v4.1-flash 已更新至1214版本。</span></td>
            <td>0.75 <code>限时折扣</code><br />(原抵扣系数：2.5)</td>
            <td>0.75 <code>限时折扣</code><br />(原抵扣系数：2.5)</td></tr>
        </tbody></table>"#;
        let rows = parse_table(HTML).expect("table");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].key, "deepseek-v4.1-flash-economy");
        assert_eq!(rows[0].input.base, 0.6);
        assert_eq!(rows[0].original, Some(2.0));
        assert_eq!(rows[1].key, "deepseek-v4.1-flash");
        assert_eq!(rows[1].input.base, 0.75);
        assert_eq!(rows[1].original, Some(2.5));
        assert!(rows[1].promo);
        // 与接口 ModelId（deepseek-v4-1-flash-261214）归一化后的别名一致
        assert_eq!(canonical("deepseek-v4-1-flash-261214"), "deepseek-v4.1-flash");
    }
}
