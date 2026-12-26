//! 登录态事件日志。
//!
//! 记录每次降级/刷新失败的触发原因、原始错误与时间，便于排查「莫名其妙自己登出」。
//! 只写错误类型、动作名和错误文案，**不写任何 Cookie / CSRF 内容**。

use crate::config::Config;
use std::io::Write;

/// 把 unix 秒转换为 UTC 的 `YYYY-MM-DD HH:MM:SS`。
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

/// 毫秒时间戳 → 指定时区偏移下的 (年, 月, 日, 时, 分)。
/// CLI 与核心共用同一套换算，避免两处 civil_from_days 实现漂移。
pub fn parts_local(ms: f64, offset_secs: i64) -> Option<(i64, u32, u32, u32, u32)> {
    if !ms.is_finite() || ms < 0.0 {
        return None;
    }
    let secs = (ms / 1000.0).floor() as i64 + offset_secs;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    Some((y, m, d, (rem / 3600) as u32, ((rem % 3600) / 60) as u32))
}

pub fn now_utc() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}Z",
        y,
        m,
        d,
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn append(cfg: &Config, line: &str) {
    let path = cfg.auth_log_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // 简单轮转：超过 2MB 时只保留最近 1000 行，避免长期常驻无限增长
    if let Ok(m) = std::fs::metadata(&path) {
        if m.len() > 2 * 1024 * 1024 {
            if let Ok(text) = std::fs::read_to_string(&path) {
                let lines: Vec<&str> = text.lines().collect();
                let start = lines.len().saturating_sub(1000);
                let _ = crate::config::write_atomic(&path, format!("{}\n", lines[start..].join("\n")).as_bytes());
            }
        }
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(f, "{line}");
    }
}

/// 记录一条登录态事件。`kind` 建议用 `degrade` / `csrf-retry` / `session-invalid` / `probe-fail`。
pub fn record(cfg: &Config, kind: &str, action: &str, detail: &str) {
    append(
        cfg,
        &format!("{} [{}] action={} {}", now_utc(), kind, action, detail),
    );
}

/// 最近一次降级记录（用于 `auth status` / doctor）。
pub fn last_degrade(cfg: &Config) -> Option<String> {
    let text = std::fs::read_to_string(cfg.auth_log_path()).ok()?;
    text.lines()
        .rev()
        .find(|l| l.contains("[degrade]"))
        .map(|l| l.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_cfg(tag: &str) -> Config {
        let dir = std::env::temp_dir().join(format!("arkplan-authlog-{}-{}", tag, std::process::id()));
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
    fn formats_utc() {
        // 2026-11-20T00:00:00Z = 1795132800
        let days = 1795132800i64.div_euclid(86_400);
        let (y, m, d) = super::civil_from_days(days);
        assert_eq!((y, m, d), (2026, 11, 20));
    }

    #[test]
    fn formats_local_offset() {
        // 2026-11-20T00:00:00Z 在 UTC+8 下应为 08:00
        let got = super::parts_local(1_795_132_800_000.0, 8 * 3600).unwrap();
        assert_eq!(got, (2026, 11, 20, 8, 0));
        assert!(super::parts_local(-1.0, 8 * 3600).is_none());
    }

    #[test]
    fn records_and_finds_last_degrade() {
        let cfg = temp_cfg("degrade");
        assert!(last_degrade(&cfg).is_none(), "无日志时应返回 None");
        record(&cfg, "csrf-retry", "probe", "err=InvalidCSRFToken");
        record(&cfg, "degrade", "GetAgentPlanAFPUsage", "reason=会话已失效 err=AuthFailure");
        let last = last_degrade(&cfg).expect("应能读到降级记录");
        assert!(last.contains("[degrade]"));
        assert!(last.contains("reason=会话已失效"));
        assert!(last.contains("AuthFailure"));
        let _ = std::fs::remove_dir_all(&cfg.data_dir);
    }
}
