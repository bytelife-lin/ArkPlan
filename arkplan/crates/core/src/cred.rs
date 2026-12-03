//! 登录凭证的本机加密存储。
//!
//! Windows 下用 DPAPI（CryptProtectData）加密，密文绑定当前用户账户：
//! 换用户或换机器都无法解密，也不需要自己管理密钥。
//! 保存内容：Cookie 头、CSRF Token、账号 ID —— 即调用接口所需的全部凭据。
//! 文件位置：`<data_dir>/auth.bin`，退出登录时删除。

use crate::config::Config;
use std::path::Path;

const MAGIC: &[u8] = b"AKP1";

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct StoredAuth {
    pub cookie_header: String,
    pub csrf: String,
    pub account_id: Option<String>,
}

/// 加密写入。失败只返回错误，不阻断登录流程（调用方通常忽略）。
pub fn save(cfg: &Config, data: &StoredAuth) -> std::io::Result<()> {
    let plain = serde_json::to_vec(data).map_err(std::io::Error::other)?;
    let sealed = protect(&plain)?;
    if let Some(parent) = cfg.auth_file().parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut out = Vec::with_capacity(MAGIC.len() + sealed.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&sealed);
    std::fs::write(cfg.auth_file(), out)
}

/// 读取并解密。文件不存在、格式不符或解密失败（例如换了用户）都返回 None。
pub fn load(cfg: &Config) -> Option<StoredAuth> {
    let raw = std::fs::read(cfg.auth_file()).ok()?;
    if raw.len() <= MAGIC.len() || !raw.starts_with(MAGIC) {
        return None;
    }
    let plain = unprotect(&raw[MAGIC.len()..]).ok()?;
    serde_json::from_slice(&plain).ok()
}

/// 删除本地凭证；不存在也算成功。
pub fn clear(cfg: &Config) -> std::io::Result<()> {
    match std::fs::remove_file(cfg.auth_file()) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

pub fn exists(path: &Path) -> bool {
    path.exists()
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::io;

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(
            data_in: *const DataBlob,
            descr: *const u16,
            entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt: *mut c_void,
            flags: u32,
            data_out: *mut DataBlob,
        ) -> i32;
        fn CryptUnprotectData(
            data_in: *const DataBlob,
            descr: *mut *mut u16,
            entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt: *mut c_void,
            flags: u32,
            data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(ptr: *mut c_void) -> *mut c_void;
    }

    // CRYPTPROTECT_UI_FORBIDDEN：后台调用时不弹任何 UI
    const UI_FORBIDDEN: u32 = 0x1;

    pub fn protect(plain: &[u8]) -> io::Result<Vec<u8>> {
        let mut input = DataBlob {
            cb_data: plain.len() as u32,
            pb_data: plain.as_ptr() as *mut u8,
        };
        let mut out = DataBlob {
            cb_data: 0,
            pb_data: std::ptr::null_mut(),
        };
        let ok = unsafe {
            CryptProtectData(
                &mut input,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let buf = unsafe { std::slice::from_raw_parts(out.pb_data, out.cb_data as usize).to_vec() };
        unsafe { LocalFree(out.pb_data as *mut c_void) };
        Ok(buf)
    }

    pub fn unprotect(sealed: &[u8]) -> io::Result<Vec<u8>> {
        let mut input = DataBlob {
            cb_data: sealed.len() as u32,
            pb_data: sealed.as_ptr() as *mut u8,
        };
        let mut out = DataBlob {
            cb_data: 0,
            pb_data: std::ptr::null_mut(),
        };
        let ok = unsafe {
            CryptUnprotectData(
                &mut input,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let buf = unsafe { std::slice::from_raw_parts(out.pb_data, out.cb_data as usize).to_vec() };
        unsafe { LocalFree(out.pb_data as *mut c_void) };
        Ok(buf)
    }
}

#[cfg(not(windows))]
mod imp {
    use std::io;
    pub fn protect(_plain: &[u8]) -> io::Result<Vec<u8>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "当前平台暂不支持凭证加密存储",
        ))
    }
    pub fn unprotect(_sealed: &[u8]) -> io::Result<Vec<u8>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "当前平台暂不支持凭证加密存储",
        ))
    }
}

fn protect(plain: &[u8]) -> std::io::Result<Vec<u8>> {
    imp::protect(plain)
}

fn unprotect(sealed: &[u8]) -> std::io::Result<Vec<u8>> {
    imp::unprotect(sealed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_cfg(tag: &str) -> Config {
        let dir = std::env::temp_dir().join(format!("arkplan-cred-{}-{}", tag, std::process::id()));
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
    fn save_load_clear_roundtrip() {
        let cfg = temp_cfg("roundtrip");
        let data = StoredAuth {
            cookie_header: "csrfToken=abc; AccountID=2100000000".into(),
            csrf: "abc".into(),
            account_id: Some("2100000000".into()),
        };
        save(&cfg, &data).unwrap();

        // 密文不能包含明文片段
        let raw = std::fs::read(cfg.auth_file()).unwrap();
        let text = String::from_utf8_lossy(&raw);
        assert!(!text.contains("csrfToken=abc"), "凭证不应以明文落盘");

        let back = load(&cfg).expect("应能解密读回");
        assert_eq!(back.csrf, data.csrf);
        assert_eq!(back.cookie_header, data.cookie_header);

        clear(&cfg).unwrap();
        assert!(load(&cfg).is_none());
        clear(&cfg).unwrap(); // 幂等
        let _ = std::fs::remove_dir_all(&cfg.data_dir);
    }
}
