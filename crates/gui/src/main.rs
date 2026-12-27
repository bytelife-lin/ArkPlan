#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use arkplan_core::model::{ApplyOutcome, LatestModel, Preflight, StatusView, UsageView, VerifyOutcome};
use arkplan_core::AppCore;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tauri_plugin_positioner::{on_tray_event, Position, WindowExt};
use tokio::sync::Mutex;

type Core = Arc<Mutex<AppCore>>;

/// 布局调试（--debug-tray）：托盘菜单常驻显示并注入样例数据，便于像素核对
static DEBUG_TRAY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 托盘：自绘 HTML 弹出菜单（tray-menu 窗口），已移除原生菜单。
struct TrayState {
    icon: StdMutex<Option<TrayIcon>>,
    tooltip: StdMutex<String>,
    /// 最近一次用量（key → 使用率），用于绘制三层同心圆图标
    usage: StdMutex<Vec<(String, f32)>>,
    /// 托盘图标最近一次的位置与尺寸（物理像素），用于精确定位自绘菜单
    tray_rect: StdMutex<Option<(tauri::PhysicalPosition<f64>, tauri::PhysicalSize<f64>)>>,
}

#[tauri::command]
async fn app_state(core: State<'_, Core>) -> Result<StatusView, String> {
    let core = core.inner().clone();
    let c = core.lock().await;
    Ok(c.status_view())
}

#[tauri::command]
async fn startup_probe(core: State<'_, Core>) -> Result<StatusView, String> {
    let core = core.inner().clone();
    let mut c = core.lock().await;
    Ok(c.startup_probe().await)
}

#[tauri::command]
async fn audit_log(core: State<'_, Core>, limit: Option<usize>) -> Result<Vec<serde_json::Value>, String> {
    let core = core.inner().clone();
    let c = core.lock().await;
    Ok(c.audit_tail(limit.unwrap_or(50)))
}

#[tauri::command]
async fn start_login(core: State<'_, Core>) -> Result<StatusView, String> {
    let core = core.inner().clone();
    let mut c = core.lock().await;
    c.start_login().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn check_login(core: State<'_, Core>) -> Result<StatusView, String> {
    let core = core.inner().clone();
    let mut c = core.lock().await;
    Ok(c.check_login().await)
}

#[tauri::command]
async fn get_usage(core: State<'_, Core>) -> Result<UsageView, String> {
    let core = core.inner().clone();
    let mut c = core.lock().await;
    c.usage().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn get_models(core: State<'_, Core>) -> Result<Vec<LatestModel>, String> {
    let core = core.inner().clone();
    let mut c = core.lock().await;
    c.models().await.map_err(|e| e.to_string())
}

/// 抵扣系数数据时间/是否降级，用于界面标注
#[tauri::command]
async fn get_credits_meta(
    core: State<'_, Core>,
) -> Result<Option<arkplan_core::credits::CreditsMeta>, String> {
    let core = core.inner().clone();
    let c = core.lock().await;
    Ok(c.credits_meta())
}

/// 套餐订阅信息（到期时间等）：读取失败返回 None，前端静默不展示。
#[tauri::command]
async fn get_subscription(
    core: State<'_, Core>,
) -> Result<Option<arkplan_core::model::SubscriptionInfo>, String> {
    let core = core.inner().clone();
    let mut c = core.lock().await;
    Ok(c.subscription(false).await.ok())
}

/// 代理设置：返回当前配置与实际生效的地址（含系统代理兜底）
#[tauri::command]
async fn get_proxy(core: State<'_, Core>) -> Result<arkplan_core::proxy::ProxyStatus, String> {
    let core = core.inner().clone();
    let c = core.lock().await;
    Ok(c.proxy_status())
}

#[tauri::command]
async fn set_proxy(
    core: State<'_, Core>,
    enabled: bool,
    url: String,
) -> Result<arkplan_core::proxy::ProxyStatus, String> {
    let core = core.inner().clone();
    let mut c = core.lock().await;
    c.set_proxy(enabled, &url).map_err(|e| e.to_string())
}

/// 设置用量告警阈值（key → 比例，0 表示不告警）
#[tauri::command]
async fn set_usage_thresholds(
    core: State<'_, Core>,
    thresholds: std::collections::BTreeMap<String, f64>,
) -> Result<(), String> {
    let core = core.inner().clone();
    let c = core.lock().await;
    c.cfg
        .set_usage_thresholds(&thresholds)
        .map_err(|e| e.to_string())
}

/// 主界面「当前模型」大卡片是否展示（默认关闭，持久化在 settings.json）
#[tauri::command]
async fn get_show_current_model(core: State<'_, Core>) -> Result<bool, String> {
    let core = core.inner().clone();
    let c = core.lock().await;
    Ok(c.cfg.show_current_model())
}

#[tauri::command]
async fn set_show_current_model(core: State<'_, Core>, show: bool) -> Result<(), String> {
    let core = core.inner().clone();
    let c = core.lock().await;
    c.cfg
        .set_show_current_model(show)
        .map_err(|e| e.to_string())
}

/// 退出登录：清 Cookie、关受控浏览器、删独立 profile 与本地加密凭证。
#[tauri::command]
async fn logout(core: State<'_, Core>) -> Result<StatusView, String> {
    let core = core.inner().clone();
    let mut c = core.lock().await;
    Ok(c.logout().await)
}

#[tauri::command]
async fn preflight_switch(core: State<'_, Core>, model_id: String) -> Result<Preflight, String> {    let core = core.inner().clone();
    let mut c = core.lock().await;
    c.preflight(&model_id).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn apply_switch(core: State<'_, Core>, model_id: String) -> Result<ApplyOutcome, String> {
    let core = core.inner().clone();
    let mut c = core.lock().await;
    c.apply(&model_id).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn verify_switch(core: State<'_, Core>) -> Result<VerifyOutcome, String> {
    let core = core.inner().clone();
    let mut c = core.lock().await;
    c.verify().await.map_err(|e| e.to_string())
}

/// 前端拉到用量后同步托盘图标（三层同心圆）与 tooltip。
#[tauri::command]
fn sync_tray_usage(tray: State<'_, TrayState>, usage: UsageView) -> Result<(), String> {
    let mut parts: Vec<String> = Vec::new();
    let mut ratios: Vec<(String, f32)> = Vec::new();
    for w in &usage.windows {
        let tag = match w.key.as_str() {
            "5h" => "5h",
            "week" => "周",
            "month" => "月",
            _ => "",
        };
        if !tag.is_empty() {
            parts.push(format!("{} {:.1}%", tag, w.ratio * 100.0));
        }
        ratios.push((w.key.clone(), w.ratio as f32));
    }
    let tip = format!("火山方舟 Agent Plan · {}", parts.join(" · "));
    *tray.tooltip.lock().map_err(|e| e.to_string())? = tip.clone();
    *tray.usage.lock().map_err(|e| e.to_string())? = ratios.clone();

    let guard = tray.icon.lock().map_err(|e| e.to_string())?;
    if let Some(t) = guard.as_ref() {
        let _ = t.set_icon(Some(make_rings_icon(&ratios)));
        let _ = t.set_tooltip(Some(tooltip_clamp(&tip)));
    }
    Ok(())
}

fn tooltip_clamp(s: &str) -> String {
    s.chars().take(120).collect()
}

/// 三层同心圆托盘图标：内层实心=月、中层圆环=周、外层圆环=5 小时；
/// 每层颜色随其使用率由绿→黄→红变化。透明底、32×32 生成，避免高 DPI 模糊。
fn make_rings_icon(ratios: &[(String, f32)]) -> tauri::image::Image<'static> {
    const S: usize = 32;
    const SS: usize = 4; // 每像素 4×4 超采样，边缘更干净

    let find = |key: &str| ratios.iter().find(|(k, _)| k == key).map(|(_, r)| *r);
    // (使用率, 外半径, 内半径)：外层 5 小时 / 中层周 / 内层月。
    // 32px 画布几何中心 16.0：外径 16 正好贴满画布；两处间隔各 1px（5–6、10–11），
    // 径向宽度：外层 5px / 中层 4px / 内层实心直径 10px。
    let layers = [
        (find("5h"), 16.0f32, 11.0f32),
        (find("week"), 10.0f32, 6.0f32),
        (find("month"), 5.0f32, 0.0f32),
    ];

    let mut rgba = vec![0u8; S * S * 4];
    let c = S as f32 / 2.0;
    let n = (SS * SS) as f32;
    for y in 0..S {
        for x in 0..S {
            let mut acc = [0f32; 3];
            let mut hits = 0f32;
            for sy in 0..SS {
                for sx in 0..SS {
                    let px = x as f32 + (sx as f32 + 0.5) / SS as f32;
                    let py = y as f32 + (sy as f32 + 0.5) / SS as f32;
                    let d = ((px - c) * (px - c) + (py - c) * (py - c)).sqrt();
                    for (ratio, outer, inner) in layers {
                        if d <= outer && d >= inner {
                            let (r, g, b) = ring_color(ratio);
                            acc[0] += r as f32;
                            acc[1] += g as f32;
                            acc[2] += b as f32;
                            hits += 1.0;
                            break;
                        }
                    }
                }
            }
            if hits > 0.0 {
                let i = (y * S + x) * 4;
                rgba[i] = (acc[0] / hits).round() as u8;
                rgba[i + 1] = (acc[1] / hits).round() as u8;
                rgba[i + 2] = (acc[2] / hits).round() as u8;
                rgba[i + 3] = ((hits / n) * 255.0).round() as u8;
            }
        }
    }
    tauri::image::Image::new_owned(rgba, S as u32, S as u32)
}

/// 使用率 → 颜色：0 绿 → 0.5 黄 → 1 红；无数据时为中性灰。
fn ring_color(ratio: Option<f32>) -> (u8, u8, u8) {
    let Some(r) = ratio else {
        return (138, 144, 153);
    };
    hsl_to_rgb(120.0 * (1.0 - r.clamp(0.0, 1.0)), 0.72, 0.46)
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (u8, u8, u8) {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    let to = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    (to(r), to(g), to(b))
}

/// 在主线程重建托盘图标（携带 tooltip 与三层用量圆环，无原生菜单）。替换旧图标。
fn rebuild_tray(app: &AppHandle) {
    let state = app.state::<TrayState>();
    let tooltip = state.tooltip.lock().unwrap().clone();
    let ratios = state.usage.lock().unwrap().clone();
    let builder = TrayIconBuilder::with_id("main-tray")
        .icon(make_rings_icon(&ratios))
        .show_menu_on_left_click(false)
        .tooltip(if tooltip.is_empty() {
            "火山方舟 Agent Plan 用量与模型".to_string()
        } else {
            tooltip_clamp(&tooltip)
        })
        .on_tray_icon_event(|tray, ev| {
            // 记录托盘图标位置，供自绘菜单定位使用
            on_tray_event(tray.app_handle(), &ev);
            if let TrayIconEvent::Click { rect, .. }
            | TrayIconEvent::Enter { rect, .. }
            | TrayIconEvent::Move { rect, .. } = &ev
            {
                let pos = rect.position.to_physical::<f64>(1.0);
                let size = rect.size.to_physical::<f64>(1.0);
                let app = tray.app_handle();
                if let Ok(mut g) = app.state::<TrayState>().tray_rect.lock() {
                    *g = Some((pos, size));
                }
            }
            if let TrayIconEvent::Click {
                button,
                button_state: MouseButtonState::Up,
                ..
            } = ev
            {
                match button {
                    // 左键打开主界面，右键弹出自绘菜单
                    MouseButton::Left => show_main(tray.app_handle()),
                    MouseButton::Right => open_tray_menu(tray.app_handle()),
                    _ => {}
                }
            }
        });
    match builder.build(app) {
        Ok(new_tray) => {
            let mut guard = state.icon.lock().unwrap();
            // 旧图标先移除再替换，避免占位
            if let Some(old) = guard.take() {
                let _ = old.set_visible(false);
            }
            *guard = Some(new_tray);
        }
        Err(_) => {}
    }
}

fn main() {
    use tauri_plugin_window_state::StateFlags;
    if let Err(e) = tauri::Builder::default()
        .plugin(tauri_plugin_positioner::init())
        // 记住窗口位置/大小；排除 VISIBLE 状态，避免 --minimized 自启时被恢复成可见
        .plugin(
            tauri_plugin_window_state::Builder::default()
                .with_state_flags(StateFlags::all() & !StateFlags::VISIBLE)
                // 托盘菜单尺寸由内容决定，不参与位置/尺寸记忆
                .with_denylist(&["tray-menu"])
                .build(),
        )
        .manage(Arc::new(Mutex::new(AppCore::new())))
        .manage(TrayState {
            icon: StdMutex::new(None),
            tooltip: StdMutex::new(String::new()),
            usage: StdMutex::new(Vec::new()),
            tray_rect: StdMutex::new(None),
        })
        .invoke_handler(tauri::generate_handler![
            app_state,
            startup_probe,
            audit_log,
            start_login,
            check_login,
            get_usage,
            get_models,
            get_credits_meta,
            get_subscription,
            get_proxy,
            set_proxy,
            set_usage_thresholds,
            get_show_current_model,
            set_show_current_model,
            get_persist_auth,
            set_persist_auth,
            get_keep_browser_on_quit,
            set_keep_browser_on_quit,
            logout,
            preflight_switch,
            apply_switch,
            verify_switch,
            sync_tray_usage,
            show_tray_menu,
            hide_tray_menu,
            resize_tray_menu,
            show_main_window,
            quit_app,
            open_url,
            switch_model,
            get_autostart,
            set_autostart
        ])
        .setup(|app| {
            #[cfg(windows)]
            promote_tray_icon();
            // 初始托盘（仅图标 + tooltip + 告警角标）；菜单为自绘 tray-menu 窗口，数据在展示时前端拉取
            rebuild_tray(app.handle());
            // 窗口默认 visible=false；开机自启（--minimized）时保持隐藏仅驻留托盘，正常启动则显示
            if !std::env::args().any(|a| a == "--minimized") {
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.show();
                }
            }
            // 布局调试：把托盘菜单显示在固定位置，便于截图/像素核对
            if std::env::args().any(|a| a == "--debug-tray") {
                DEBUG_TRAY.store(true, std::sync::atomic::Ordering::SeqCst);
                let h = app.handle().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(2500));
                    let h2 = h.clone();
                    let _ = h.run_on_main_thread(move || {
                        if let Some(w) = h2.get_webview_window("tray-menu") {
                            let _ = w.set_position(tauri::PhysicalPosition::new(300, 300));
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    });
                    std::thread::sleep(Duration::from_millis(900));
                    let h3 = h.clone();
                    let _ = h.run_on_main_thread(move || {
                        if let Some(w) = h3.get_webview_window("tray-menu") {
                            let _ = w.eval("window.__forceDemo && window.__forceDemo(true)");
                        }
                    });
                });
            }
            Ok(())
        })        .on_window_event(|window, event| {
            match event {
                // 托盘菜单：失去焦点即收起（点击外部关闭）；调试模式下保持显示
                WindowEvent::Focused(false)
                    if window.label() == "tray-menu"
                        && !DEBUG_TRAY.load(std::sync::atomic::Ordering::SeqCst) =>
                {
                    let _ = window.hide();
                }
                WindowEvent::CloseRequested { api, .. } => {
                    api.prevent_close();
                    // 托盘菜单窗口仅隐藏；主窗口关闭 = 隐藏到托盘，真正退出走托盘菜单「退出」
                    if window.label() == "tray-menu" {
                        let _ = window.hide();
                        return;
                    }
                    let _ = window.hide();
                }
                _ => {}
            }
        })
        .run(tauri::generate_context!())
    {
        // release 无控制台：启动失败时尽力落盘，避免“进程直接消失”
        let dir = dirs_log_dir();
        let msg = format!("{} 启动失败: {e}", "arkplan-gui");
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("startup.log"), msg);
        std::process::exit(1);
    }
}

/// 与核心一致的日志目录（%LOCALAPPDATA%\ArkPlanTool\logs）
fn dirs_log_dir() -> std::path::PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("ArkPlanTool")
        .join("logs")
}

/// Windows 11：把本应用的托盘图标设为「在任务栏显示」（否则新图标默认收进折叠区）
#[cfg(windows)]
fn promote_tray_icon() {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Ok(root) = RegKey::predef(HKEY_CURRENT_USER).open_subkey("Control Panel\\NotifyIconSettings")
    else {
        return; // Win10 无此键，静默跳过
    };
    for sk in root.enum_keys().flatten() {
        let Ok(k) = root.open_subkey_with_flags(&sk, winreg::enums::KEY_SET_VALUE | winreg::enums::KEY_QUERY_VALUE) else {
            continue;
        };
        if let Ok(path) = k.get_value::<String, _>("ExecutablePath") {
            if path.eq_ignore_ascii_case(&exe.to_string_lossy()) {
                let _ = k.set_value("IsPromoted", &1u32);
            }
        }
    }
}

fn show_main(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// 显示自绘托盘菜单：底边贴托盘图标上沿、水平居中于图标，并夹紧在图标所在屏幕内。
fn open_tray_menu(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("tray-menu") {
        let _ = win.show();
        place_tray_menu(&win);
        let _ = win.set_focus();
    }
}

/// 按托盘图标位置计算菜单窗口坐标：优先放在图标上方，空间不足则放到下方；
/// 水平方向夹紧在屏幕内，垂直方向保证不超出屏幕上下边界。
fn place_tray_menu(win: &tauri::WebviewWindow) {
    let Ok(size) = win.outer_size() else { return };
    place_tray_menu_with(win, size.width as i32, size.height as i32);
}

/// 以给定的物理尺寸计算并设置菜单位置（物理像素）。
fn place_tray_menu_with(win: &tauri::WebviewWindow, w: i32, h: i32) {
    let Some((tray_pos, tray_size)) = tray_icon_rect(win.app_handle()) else {
        // 尚未收到托盘事件：退回插件定位（带屏幕约束）
        let _ = win.move_window_constrained(Position::TrayCenter);
        return;
    };
    let (tx, ty) = (tray_pos.x as i32, tray_pos.y as i32);
    let (tw, th) = (tray_size.width as i32, tray_size.height as i32);

    // 图标所在屏幕（多显示器时按图标坐标取）
    let monitor = win
        .monitor_from_point(tray_pos.x, tray_pos.y)
        .ok()
        .flatten()
        .or_else(|| win.current_monitor().ok().flatten());
    let (mx, my, mw, mh) = match monitor {
        Some(m) => (
            m.position().x,
            m.position().y,
            m.size().width as i32,
            m.size().height as i32,
        ),
        None => (0, 0, 1920, 1080),
    };

    const GAP: i32 = 4; // 与图标之间的间隙
    const MARGIN: i32 = 4; // 与屏幕边缘的最小距离

    // 垂直：默认底边在图标上方；上方放不下则改为图标下方
    let mut y = ty - h - GAP;
    if y < my + MARGIN {
        let below = ty + th + GAP;
        y = if below + h <= my + mh - MARGIN {
            below
        } else {
            (my + mh - MARGIN - h).max(my + MARGIN)
        };
    }
    // 水平：以图标中心对齐，再夹紧到屏幕内
    let mut x = tx + tw / 2 - w / 2;
    x = x.clamp(mx + MARGIN, (mx + mw - MARGIN - w).max(mx + MARGIN));

    let _ = win.set_position(tauri::PhysicalPosition::new(x, y));
}

/// 读取托盘图标最近一次的位置与尺寸（由 positioner 插件在托盘事件中记录）。
fn tray_icon_rect(app: &AppHandle) -> Option<(tauri::PhysicalPosition<f64>, tauri::PhysicalSize<f64>)> {
    *app.state::<TrayState>().tray_rect.lock().ok()?
}

/// 前端测量内容尺寸后调整菜单窗口大小，并重新定位（保持底边贴图标）。
/// 前端测出的是 CSS 像素（逻辑像素），因此必须用 LogicalSize 设置，
/// 否则在 125%/150% 缩放下会与物理像素混用，导致窗口比内容更宽或更窄。
#[tauri::command]
fn resize_tray_menu(app: AppHandle, width: f64, height: f64) -> Result<(), String> {
    let app2 = app.clone();
    app.run_on_main_thread(move || {
        if let Some(win) = app2.get_webview_window("tray-menu") {
            let w = width.clamp(160.0, 640.0);
            let h = height.clamp(80.0, 900.0);
            let _ = win.set_size(tauri::LogicalSize::new(w, h));
            if win.is_visible().unwrap_or(false) {
                let scale = win.scale_factor().unwrap_or(1.0);
                // 立刻按新尺寸重算位置，避免等 outer_size 刷新造成一帧错位
                place_tray_menu_with(
                    &win,
                    (w * scale).round() as i32,
                    (h * scale).round() as i32,
                );
            }
        }
    })
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn show_tray_menu(app: AppHandle) -> Result<(), String> {
    let app2 = app.clone();
    app.run_on_main_thread(move || open_tray_menu(&app2))
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn hide_tray_menu(app: AppHandle) -> Result<(), String> {
    let app2 = app.clone();
    app.run_on_main_thread(move || {
        if let Some(win) = app2.get_webview_window("tray-menu") {
            let _ = win.hide();
        }
    })
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn show_main_window(app: AppHandle) -> Result<(), String> {
    let app2 = app.clone();
    app.run_on_main_thread(move || show_main(&app2))
        .map_err(|e| e.to_string())
}

/// 托盘「退出」：按设置关闭或保留受控浏览器，再结束进程。
/// 必须在这里显式处理浏览器：Tauri 的退出路径不执行析构，`Browser::drop` 的 kill 永远不会跑。
#[tauri::command]
async fn quit_app(app: AppHandle, core: State<'_, Core>) -> Result<(), String> {
    let core = core.inner().clone();
    // 最多等 3 秒（可能有慢请求占着锁）：超时也要退出，不让用户卡在「退不出」
    let _ = tokio::time::timeout(Duration::from_secs(3), async {
        let mut c = core.lock().await;
        if c.cfg.keep_browser_on_quit() {
            // 保留浏览器继续运行，下次启动通过端口文件复用会话
            c.keep_browser_alive();
        } else {
            // 默认：优雅关闭，避免留下带登录态和 CDP 端口的孤儿 Chrome
            c.shutdown_browser().await;
        }
    })
    .await;
    // 托盘图标在 TrayIcon::drop 里才会 NIM_DELETE；退出路径不执行析构，
    // 必须先在主线程显式 drop，否则会在托盘留下「鼠标划过才消失」的幽灵图标。
    let app2 = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Ok(mut guard) = app2.state::<TrayState>().icon.lock() {
            let _ = guard.take();
        }
    });
    // 事件循环按派发顺序处理：先删图标，再退出
    app.exit(0);
    Ok(())
}

/// 用系统默认浏览器打开外部链接。只允许火山引擎官方域名，避免任意 URL 被打开。
#[tauri::command]
fn open_url(url: String) -> Result<(), String> {
    const ALLOWED_PREFIXES: [&str; 2] = [
        "https://console.volcengine.com/",
        "https://docs.volcengine.com/",
    ];
    if !ALLOWED_PREFIXES.iter().any(|p| url.starts_with(p)) {
        return Err("不允许打开的地址".into());
    }
    open_in_browser(&url).map_err(|e| format!("打开浏览器失败: {e}"))
}

#[cfg(windows)]
fn open_in_browser(url: &str) -> std::io::Result<()> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: *mut std::ffi::c_void,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show_cmd: i32,
        ) -> *mut std::ffi::c_void;
    }
    let op = wide("open");
    let file = wide(url);
    let ret = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        )
    };
    // ShellExecuteW 返回值大于 32 表示成功
    if (ret as isize) > 32 {
        Ok(())
    } else {
        Err(std::io::Error::other("ShellExecuteW 调用失败"))
    }
}

#[cfg(not(windows))]
fn open_in_browser(url: &str) -> std::io::Result<()> {
    std::process::Command::new("xdg-open")
        .arg(url)
        .spawn()
        .map(|_| ())
}

/// 托盘/主界面点模型：直接切换（预检 → 提交），不再要求二次确认。
/// 切换成功后广播给所有窗口，让另一侧（尤其是托盘发起的切换）同步刷新模型列表。
#[tauri::command]
async fn switch_model(
    app: AppHandle,
    core: State<'_, Core>,
    model_id: String,
) -> Result<(), String> {
    let core = core.inner().clone();
    {
        let mut c = core.lock().await;
        c.preflight(&model_id).await.map_err(|e| e.to_string())?;
        c.apply(&model_id).await.map_err(|e| e.to_string())?;
    }
    let _ = app.emit("models-changed", model_id);
    Ok(())
}

/// 读取「保存登录凭证」开关（默认关闭）。
#[tauri::command]
async fn get_persist_auth(core: State<'_, Core>) -> Result<bool, String> {
    let core = core.inner().clone();
    let c = core.lock().await;
    Ok(c.persist_auth_enabled())
}

/// 设置「保存登录凭证」：开启即保存当前凭证，关闭则删除本地文件。
#[tauri::command]
async fn set_persist_auth(core: State<'_, Core>, on: bool) -> Result<bool, String> {
    let core = core.inner().clone();
    let mut c = core.lock().await;
    c.set_persist_auth(on).map_err(|e| e.to_string())
}

/// 「退出时保留浏览器」开关：开启后退出不关闭受控浏览器，下次启动直接复用会话。
#[tauri::command]
async fn get_keep_browser_on_quit(core: State<'_, Core>) -> Result<bool, String> {
    let core = core.inner().clone();
    let c = core.lock().await;
    Ok(c.cfg.keep_browser_on_quit())
}

#[tauri::command]
async fn set_keep_browser_on_quit(core: State<'_, Core>, on: bool) -> Result<bool, String> {
    let core = core.inner().clone();
    let c = core.lock().await;
    c.cfg.set_keep_browser_on_quit(on).map_err(|e| e.to_string())?;
    Ok(on)
}

/// 开机自启：注册表 Run 键（当前用户）。
const AUTOSTART_RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const AUTOSTART_VALUE_NAME: &str = "ArkPlan";

/// 自启命令：当前 exe 路径 + `--minimized`（启动即最小化到托盘，不弹主窗口）。
#[cfg(windows)]
fn autostart_run_command() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    Some(format!("\"{}\" --minimized", exe.to_string_lossy()))
}

/// 读取开机自启状态（HKCU Run 键是否存在本应用值）。
fn autostart_enabled() -> bool {
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;
        let Ok(key) = RegKey::predef(HKEY_CURRENT_USER).open_subkey(AUTOSTART_RUN_KEY) else {
            return false;
        };
        key.get_value::<String, _>(AUTOSTART_VALUE_NAME).is_ok()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 写入/删除开机自启项，返回操作后的状态。
fn apply_autostart(enabled: bool) -> Result<bool, String> {
    #[cfg(windows)]
    {
        use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};
        use winreg::RegKey;
        let key = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(AUTOSTART_RUN_KEY, KEY_SET_VALUE)
            .map_err(|e| format!("无法打开注册表 Run 键: {e}"))?;
        if enabled {
            let cmd =
                autostart_run_command().ok_or_else(|| "无法获取当前程序路径".to_string())?;
            key.set_value(AUTOSTART_VALUE_NAME, &cmd)
                .map_err(|e| format!("写入自启项失败: {e}"))?;
        } else {
            // 删除时容忍值不存在
            let _ = key.delete_value(AUTOSTART_VALUE_NAME);
        }
        Ok(enabled)
    }
    #[cfg(not(windows))]
    {
        let _ = enabled;
        Err("当前平台不支持开机自启".into())
    }
}

#[tauri::command]
fn get_autostart() -> Result<bool, String> {
    Ok(autostart_enabled())
}

#[tauri::command]
fn set_autostart(enabled: bool) -> Result<bool, String> {
    apply_autostart(enabled)
}

#[cfg(test)]
mod icon_tests {
    use super::*;

    fn px(img: &tauri::image::Image, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * img.width() + x) * 4) as usize;
        let d = img.rgba();
        [d[i], d[i + 1], d[i + 2], d[i + 3]]
    }

    #[test]
    fn rings_icon_is_32x32_with_transparent_corners() {
        let img = make_rings_icon(&[]);
        assert_eq!((img.width(), img.height()), (32, 32));
        // 四角在圆形之外，必须完全透明（托盘底色干净）
        for (x, y) in [(0, 0), (31, 0), (0, 31), (31, 31)] {
            assert_eq!(px(&img, x, y)[3], 0, "corner ({x},{y}) should be transparent");
        }
        // 圆心属于内层实心（月），必须不透明
        assert_eq!(px(&img, 16, 16)[3], 255, "center should be opaque");
    }

    #[test]
    fn ring_color_goes_green_to_red_with_usage() {
        let low = ring_color(Some(0.05));
        let mid = ring_color(Some(0.5));
        let high = ring_color(Some(0.95));
        // 低用量偏绿：绿通道明显大于红
        assert!(low.1 > low.0 + 40, "low usage should be green-ish: {low:?}");
        // 高用量偏红：红通道明显大于绿
        assert!(high.0 > high.1 + 40, "high usage should be red-ish: {high:?}");
        // 中段介于两者之间（黄：红绿都高、蓝低）
        assert!(mid.0 > 150 && mid.1 > 100, "mid usage should be yellow-ish: {mid:?}");
        // 无数据为中性灰（三通道接近）
        let none = ring_color(None);
        assert!(none.0.abs_diff(none.2) < 40);
    }

    #[test]
    fn icon_pixels_change_when_usage_changes() {
        let a = make_rings_icon(&[("5h".into(), 0.1), ("week".into(), 0.1), ("month".into(), 0.1)]);
        let b = make_rings_icon(&[("5h".into(), 0.9), ("week".into(), 0.9), ("month".into(), 0.9)]);
        let (da, db) = (a.rgba(), b.rgba());
        let diff = da
            .iter()
            .zip(db.iter())
            .filter(|(x, y)| x.abs_diff(**y) > 8)
            .count();
        assert!(diff > 50, "usage change should repaint the icon (diff bytes: {diff})");
        // 三层都存在：内层实心(0) / 中层(≈7) / 外层(≈13)
        for r in [0.0f32, 7.0, 13.0] {
            let x = (16.0 + r).round() as u32;
            assert!(px(&a, x, 16)[3] > 0, "ring at r={r} missing");
        }
    }

    /// 几何约束：外径贴满画布、两处间隔恰好 1 像素、三层可分辨。
    #[test]
    fn rings_fill_canvas_with_one_pixel_gaps() {
        let img = make_rings_icon(&[]);
        // 水平中线：几何中心 16.0，像素中心 = x + 0.5
        let alpha = |x: u32| px(&img, x, 16)[3];
        // 外径贴满画布：最左/最右像素被完整覆盖（d=15.5 < 16）
        assert_eq!(alpha(0), 255, "icon should reach the left canvas edge");
        assert_eq!(alpha(31), 255, "icon should reach the right canvas edge");
        // 外层环（r 11–16）：d=11.5 / 13.5 实心
        assert_eq!(alpha(27), 255, "outer ring at d=11.5");
        assert_eq!(alpha(29), 255, "outer ring at d=13.5");
        // 外间隔（r 10–11）：d=10.5 恰好落在 1px 间隙 → 完全透明
        assert_eq!(alpha(26), 0, "outer gap (d=10.5) must be a 1px transparent ring");
        // 中层环（r 6–10）：d=6.5 / 7.5 / 9.5 实心
        for x in [22u32, 23, 25] {
            assert_eq!(alpha(x), 255, "mid ring at x={x}");
        }
        // 内间隔（r 5–6）：d=5.5 恰好落在 1px 间隙 → 完全透明
        assert_eq!(alpha(21), 0, "inner gap (d=5.5) must be a 1px transparent ring");
        // 内层实心（r 0–5）：d=0.5 / 2.5 / 4.5 全部不透明
        for x in [15u32, 16, 18, 20] {
            assert_eq!(alpha(x), 255, "inner disc at x={x}");
        }
    }
}


