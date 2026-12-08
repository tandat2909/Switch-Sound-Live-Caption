//! Lưu API key của nhà cung cấp AI.
//!
//! Ưu tiên keychain của hệ điều hành (Secret Service trên Linux, Keychain trên macOS,
//! Credential Manager trên Windows). Máy không có keychain thì lưu vào
//! `~/.config/switch-sound/ai-keys.json` với quyền chỉ chủ tài khoản đọc được (0600).

use std::collections::HashMap;
use std::path::PathBuf;

const SERVICE: &str = "switch-sound";

fn entry(provider: &str) -> Option<keyring::Entry> {
    keyring::Entry::new(SERVICE, &format!("ai:{provider}")).ok()
}

fn file_path() -> PathBuf {
    switch_sound_core::Config::path().with_file_name("ai-keys.json")
}

fn read_file() -> HashMap<String, String> {
    std::fs::read_to_string(file_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn write_file(map: &HashMap<String, String>) -> std::io::Result<()> {
    let p = file_path();
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if map.is_empty() {
        let _ = std::fs::remove_file(&p);
        return Ok(());
    }
    std::fs::write(&p, serde_json::to_string_pretty(map).unwrap_or_default())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Nơi đang lưu key.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Store {
    Keychain,
    File,
}

pub fn get(provider: &str) -> Option<String> {
    if let Some(k) = entry(provider).and_then(|e| e.get_password().ok()).filter(|k| !k.is_empty()) {
        return Some(k);
    }
    read_file().get(provider).cloned().filter(|k| !k.is_empty())
}

/// Lưu key; trả về nơi đã lưu.
pub fn set(provider: &str, key: &str) -> Result<Store, String> {
    if entry(provider).map(|e| e.set_password(key).is_ok()).unwrap_or(false) {
        // Đã vào keychain: bỏ bản trong file (nếu có từ trước).
        let mut m = read_file();
        if m.remove(provider).is_some() {
            let _ = write_file(&m);
        }
        return Ok(Store::Keychain);
    }
    let mut m = read_file();
    m.insert(provider.to_string(), key.to_string());
    write_file(&m).map_err(|e| e.to_string())?;
    Ok(Store::File)
}

pub fn delete(provider: &str) {
    if let Some(e) = entry(provider) {
        let _ = e.delete_credential();
    }
    let mut m = read_file();
    if m.remove(provider).is_some() {
        let _ = write_file(&m);
    }
}
