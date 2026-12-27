use crate::config::Config;
use crate::error::{CoreError, Result};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

type Ws = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

#[derive(Clone, Debug)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub http_only: bool,
    /// 秒级时间戳；-1 表示会话 Cookie
    pub expires: f64,
}

pub struct Cdp {
    ws: Mutex<Ws>,
    next_id: AtomicU64,
}

impl Cdp {
    async fn connect(port: u16, path: &str, timeout: Duration) -> Result<Self> {
        let url = format!("ws://127.0.0.1:{port}{path}");
        let (ws, _) = tokio::time::timeout(timeout, connect_async(&url))
            .await
            .map_err(|_| CoreError::Browser(format!("连接 CDP 超时: {url}")))?
            .map_err(|e| CoreError::Browser(format!("连接 CDP 失败: {e}")))?;
        Ok(Self {
            ws: Mutex::new(ws),
            next_id: AtomicU64::new(1),
        })
    }

    /// 顺序请求-响应；忽略无 id 的事件消息。
    pub async fn call(&self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let payload = json!({ "id": id, "method": method, "params": params }).to_string();

        let mut guard = self.ws.lock().await;
        let ws = &mut *guard;
        ws.send(Message::Text(payload))
            .await
            .map_err(|e| CoreError::Browser(format!("CDP 发送失败: {e}")))?;

        loop {
            let msg = tokio::time::timeout(Duration::from_secs(15), ws.next())
                .await
                .map_err(|_| CoreError::Browser(format!("CDP 调用超时: {method}")))?
                .ok_or_else(|| CoreError::Browser("CDP 连接已关闭".into()))?
                .map_err(|e| CoreError::Browser(format!("CDP 读取失败: {e}")))?;

            match msg {
                Message::Text(text) => {
                    let Ok(v) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    if v.get("id").and_then(|x| x.as_u64()) != Some(id) {
                        continue;
                    }
                    if let Some(err) = v.get("error") {
                        return Err(CoreError::Browser(format!("CDP {method} 失败: {err}")));
                    }
                    return Ok(v.get("result").cloned().unwrap_or(Value::Null));
                }
                Message::Ping(p) => {
                    let _ = ws.send(Message::Pong(p)).await;
                }
                Message::Close(_) => {
                    return Err(CoreError::Browser("CDP 连接被关闭".into()));
                }
                _ => {}
            }
        }
    }
}

/// 复用探测的超时：残留的 DevToolsActivePort 指向已关闭端口时，
/// Windows 上连接被拒要等约 2 秒（TCP 重试），这里必须快速失败，不能拖慢启动。
/// 本地 WebSocket 握手通常只需几毫秒，250ms 足够宽裕。
const REUSE_PROBE_TIMEOUT: Duration = Duration::from_millis(250);
/// 新启动 / 重连 CDP 的超时（本地 WebSocket 握手通常只需几毫秒）。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// 受控浏览器：独立 profile + 临时调试端口。
pub struct Browser {
    pub port: u16,
    cdp: Cdp,
    child: Option<Child>,
    /// DevToolsActivePort 路径，用于 CDP 瞬断后重连（不重启浏览器）
    port_file: std::path::PathBuf,
}

impl Browser {
    /// 只复用仍在运行的受控实例，不弹新窗口；不可用返回 None。
    pub async fn try_reuse(cfg: &Config) -> Option<Self> {
        reuse_from_port_file(&cfg.devtools_port_file()).await
    }

    pub async fn launch(cfg: &Config) -> Result<Self> {
        cfg.ensure_profile_dir()?;
        let port_file = cfg.devtools_port_file();

        // 复用上一次由本工具启动、仍在运行的实例
        if let Some(b) = reuse_from_port_file(&port_file).await {
            return Ok(b);
        }

        let exe = cfg.find_browser()?;
        let _ = std::fs::remove_file(&port_file);

        let mut cmd = Command::new(&exe);
        cmd.arg(format!("--user-data-dir={}", cfg.profile_dir.display()))
            .arg("--remote-debugging-port=0")
            .arg("--no-first-run")
            .arg("--no-default-browser-check")
            .arg("--disable-background-mode")
            .arg("about:blank")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW：不弹控制台
            cmd.creation_flags(0x0800_0000);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| CoreError::Browser(format!("启动浏览器失败: {e}")))?;

        let mut endpoint = None;
        for _ in 0..150 {
            if let Some(pair) = read_port_file(&port_file) {
                endpoint = Some(pair);
                break;
            }
            // 浏览器进程提前退出（profile 被占用、策略禁用调试端口等）：尽快失败
            if matches!(child.try_wait(), Ok(Some(_))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }

        // 失败路径必须显式结束已启动的浏览器，否则会遗留进程占用 profile（进程泄漏）
        let (port, path) = match endpoint {
            Some(pair) => pair,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(CoreError::Browser(
                    "等待 DevToolsActivePort 超时：浏览器可能已在用该 profile 运行，或被安全策略禁用调试端口"
                        .into(),
                ));
            }
        };

        let cdp = match Cdp::connect(port, &path, CONNECT_TIMEOUT).await {
            Ok(c) => c,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };
        Ok(Self {
            port,
            cdp,
            child: Some(child),
            port_file,
        })
    }

    /// CDP 瞬断后重连同一实例（不 kill、不重启登录窗口）。
    pub async fn reconnect(&mut self) -> Result<()> {
        let (port, path) = read_port_file(&self.port_file)
            .ok_or_else(|| CoreError::Browser("DevToolsActivePort 不存在".into()))?;
        let cdp = Cdp::connect(port, &path, CONNECT_TIMEOUT).await?;
        self.port = port;
        self.cdp = cdp;
        Ok(())
    }

    /// 浏览器进程是否仍在运行：有子进程句柄时看进程状态；复用实例没有句柄，
    /// 用端口文件近似判断（Chrome 正常退出时会删除 DevToolsActivePort）。
    pub fn is_alive(&mut self) -> bool {
        match self.child.as_mut() {
            Some(c) => matches!(c.try_wait(), Ok(None)),
            None => read_port_file(&self.port_file).is_some(),
        }
    }

    pub async fn open_page(&self, url: &str) -> Result<()> {
        // background:false 让新标签页切到前台。默认的 background:true 会把页面开在后台，
        // 用户看到的仍是启动参数里的 about:blank，误以为没打开页面。
        let v = self
            .cdp
            .call("Target.createTarget", json!({ "url": url, "background": false }))
            .await?;
        if let Some(id) = v.get("targetId").and_then(|x| x.as_str()) {
            // 再显式激活一次，兼容浏览器忽略 background 参数的情况
            let _ = self
                .cdp
                .call("Target.activateTarget", json!({ "targetId": id }))
                .await;
        }
        Ok(())
    }

    pub async fn cookies(&self) -> Result<Vec<Cookie>> {
        let v = self.cdp.call("Storage.getCookies", json!({})).await?;
        let arr = v
            .get("cookies")
            .and_then(|c| c.as_array())
            .cloned()
            .unwrap_or_default();
        Ok(arr
            .iter()
            .map(|c| Cookie {
                name: c.get("name").and_then(|x| x.as_str()).unwrap_or("").into(),
                value: c.get("value").and_then(|x| x.as_str()).unwrap_or("").into(),
                domain: c.get("domain").and_then(|x| x.as_str()).unwrap_or("").into(),
                http_only: c.get("httpOnly").and_then(|x| x.as_bool()).unwrap_or(false),
                expires: c.get("expires").and_then(|x| x.as_f64()).unwrap_or(-1.0),
            })
            .collect())
    }
}

impl Browser {
    /// 退出登录：清空浏览器 Cookie 与站点存储，再关闭受控浏览器，并等待进程退出。
    pub async fn clear_and_close(&mut self) -> Result<()> {
        self.close_impl(true).await
    }

    /// 优雅关闭受控浏览器（保留 profile 数据），并等待进程退出。
    /// 退出应用前应显式调用：Tauri 的退出路径不执行析构，不能依赖 Drop 来结束浏览器进程。
    pub async fn close(&mut self) -> Result<()> {
        self.close_impl(false).await
    }

    /// 放弃对浏览器进程的所有权：进程继续运行，供后续进程通过 DevToolsActivePort 复用会话，
    /// 本实例 Drop 时不再 kill。CLI `auth login` 成功后调用。
    pub fn detach(&mut self) {
        self.child = None;
    }

    async fn close_impl(&mut self, clear_site_data: bool) -> Result<()> {
        if clear_site_data {
            let _ = self
                .cdp
                .call("Network.clearBrowserCookies", json!({}))
                .await;
            let _ = self
                .cdp
                .call(
                    "Storage.clearDataForOrigin",
                    json!({ "origin": "https://console.volcengine.com", "storageTypes": "all" }),
                )
                .await;
        }
        let _ = self.cdp.call("Browser.close", json!({})).await;
        // 等待浏览器真正退出，确保 profile 文件句柄释放，便于随后删除目录。
        // 复用实例没有子进程句柄，且 Chrome 关闭后不一定删除端口文件，因此改为探测 CDP 是否已断开。
        for _ in 0..25 {
            let running = match self.child.as_mut() {
                Some(c) => matches!(c.try_wait(), Ok(None)),
                None => tokio::time::timeout(Duration::from_secs(1), self.cdp.call("Browser.getVersion", json!({})))
                    .await
                    .map(|r| r.is_ok())
                    .unwrap_or(false),
            };
            if !running {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        if let Some(child) = self.child.as_mut() {
            if !matches!(child.try_wait(), Ok(Some(_))) {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        // Chrome 关闭后不一定删除 DevToolsActivePort：残留文件会让下次启动的复用探测
        // 去连接一个已关闭的端口（Windows 上要等约 2 秒），这里主动清理。
        let _ = std::fs::remove_file(&self.port_file);
        Ok(())
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
        }
    }
}

/// 尝试通过 DevToolsActivePort 复用已在运行的受控浏览器。
/// 端口明确拒绝连接时说明文件是残留（浏览器已关闭），顺手清理，
/// 否则每次启动都要白等一次复用探测超时。
async fn reuse_from_port_file(port_file: &std::path::Path) -> Option<Browser> {
    let (port, path) = read_port_file(port_file)?;
    match Cdp::connect(port, &path, REUSE_PROBE_TIMEOUT).await {
        Ok(cdp) => Some(Browser {
            port,
            cdp,
            child: None,
            port_file: port_file.to_path_buf(),
        }),
        Err(e) => {
            // 端口拒绝连接，或超时且文件已陈旧：视为残留文件清理掉，
            // 否则每次启动都要白等一次复用探测超时。
            if is_connection_refused(&e) || port_file_is_stale(port_file) {
                let _ = std::fs::remove_file(port_file);
            }
            None
        }
    }
}

/// 连接失败后判断端口文件是否陈旧：文件写入超过 10 秒仍连不上，
/// 说明对应的浏览器已经退出（Chrome 启动时文件写入即代表调试端口已就绪）。
fn port_file_is_stale(port_file: &std::path::Path) -> bool {
    std::fs::metadata(port_file)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .map(|d| d.as_secs() > 10)
        .unwrap_or(false)
}

/// 连接被明确拒绝（Windows: os error 10061 / refused）：端口无人监听。
fn is_connection_refused(e: &CoreError) -> bool {
    match e {
        CoreError::Browser(msg) => {
            let m = msg.to_ascii_lowercase();
            m.contains("refused") || m.contains("10061")
        }
        _ => false,
    }
}

fn read_port_file(path: &std::path::Path) -> Option<(u16, String)> {
    let s = std::fs::read_to_string(path).ok()?;
    let mut lines = s.lines();
    let port = lines.next()?.trim().parse::<u16>().ok()?;
    let ws = lines.next()?.trim().to_string();
    if ws.is_empty() {
        return None;
    }
    Some((port, ws))
}
