//! Khởi động cùng hệ thống (chạy ẩn xuống khay khi đăng nhập).
//!
//! Trạng thái nằm ở chính hệ điều hành, không lưu trong cấu hình của app, nên khớp với
//! những gì trình cài đặt (`.deb`, NSIS) hay người dùng (Task Manager, Startup Applications) đã đặt:
//! - Linux: file `.desktop` theo chuẩn XDG Autostart trong `~/.config/autostart`. Bản `.deb` cài sẵn
//!   `/etc/xdg/autostart/switch-sound.desktop`; tắt thì ghi đè bằng file cùng tên có `Hidden=true`.
//! - Windows: giá trị "Switch Sound" trong `HKCU\…\CurrentVersion\Run` (giống trình cài NSIS),
//!   tính cả trạng thái bị tắt trong Task Manager (`StartupApproved`).
//! - macOS: LaunchAgent `~/Library/LaunchAgents/<bundle id>.plist`, chạy khi đăng nhập.

/// Tham số dòng lệnh khi tự chạy: ẩn cửa sổ, chỉ hiện icon khay.
const HIDDEN_ARG: &str = "--hidden";

/// Đường dẫn file chạy để ghi vào mục tự khởi động.
#[cfg_attr(windows, allow(dead_code))]
fn exe_path() -> std::io::Result<std::path::PathBuf> {
    // AppImage: file chạy thật nằm trong thư mục mount tạm, phải dùng đường dẫn file .AppImage.
    #[cfg(target_os = "linux")]
    if let Some(p) = std::env::var_os("APPIMAGE") {
        return Ok(p.into());
    }
    std::env::current_exe()
}

#[cfg(target_os = "linux")]
mod imp {
    use std::fs;
    use std::path::PathBuf;

    const FILE: &str = "switch-sound.desktop";
    const SYSTEM: &str = "/etc/xdg/autostart/switch-sound.desktop";

    fn user_file() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("autostart").join(FILE))
    }

    /// File `.desktop` có bật không (theo chuẩn XDG: `Hidden=true` là tắt;
    /// GNOME / Cinnamon còn dùng `X-GNOME-Autostart-enabled=false`).
    fn desktop_enabled(text: &str) -> bool {
        !text.lines().map(str::trim).any(|l| {
            l.eq_ignore_ascii_case("Hidden=true") || l.eq_ignore_ascii_case("X-GNOME-Autostart-enabled=false")
        })
    }

    pub fn is_enabled() -> bool {
        // File của người dùng (cùng tên) che file của hệ thống.
        if let Some(text) = user_file().and_then(|p| fs::read_to_string(p).ok()) {
            return desktop_enabled(&text);
        }
        fs::read_to_string(SYSTEM).map(|t| desktop_enabled(&t)).unwrap_or(false)
    }

    pub fn set_enabled(on: bool) -> std::io::Result<()> {
        let path = user_file().ok_or_else(|| std::io::Error::other("không tìm thấy thư mục cấu hình"))?;
        let system = std::path::Path::new(SYSTEM).exists();
        if !on && !system {
            return match fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        let exe = super::exe_path()?;
        // Đường dẫn có dấu cách phải đặt trong ngoặc kép (chuẩn Desktop Entry).
        let exe = exe.to_string_lossy();
        let exe = if exe.contains(' ') { format!("\"{exe}\"") } else { exe.into_owned() };
        let text = format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             Name=Switch Sound\n\
             Exec={exe} {arg}\n\
             Icon=switch-sound\n\
             Terminal=false\n\
             X-GNOME-Autostart-enabled={on}\n\
             Hidden={hidden}\n",
            arg = super::HIDDEN_ARG,
            hidden = !on,
        );
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(&path, text)
    }

    #[cfg(test)]
    mod tests {
        use super::desktop_enabled;

        #[test]
        fn doc_trang_thai_desktop() {
            assert!(desktop_enabled("[Desktop Entry]\nExec=a\nX-GNOME-Autostart-enabled=true\n"));
            assert!(!desktop_enabled("[Desktop Entry]\nHidden=true\n"));
            assert!(!desktop_enabled("[Desktop Entry]\nX-GNOME-Autostart-enabled=false\n"));
        }
    }
}

#[cfg(windows)]
mod imp {
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
    use windows::Win32::System::Registry::{
        RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
    };

    const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    const APPROVED: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run");
    /// Trùng tên giá trị trình cài NSIS ghi (`APPNAME`).
    const NAME: PCWSTR = w!("Switch Sound");

    fn check(e: WIN32_ERROR) -> std::io::Result<()> {
        if e == ERROR_SUCCESS { Ok(()) } else { Err(std::io::Error::from_raw_os_error(e.0 as i32)) }
    }

    pub fn is_enabled() -> bool {
        let mut size = 0u32;
        let has_run = unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, NAME, RRF_RT_REG_SZ, None, None, Some(&mut size)) };
        if has_run != ERROR_SUCCESS {
            return false;
        }
        // Task Manager tắt mục khởi động bằng cách ghi byte đầu = số lẻ (03) vào StartupApproved.
        let mut data = [0u8; 12];
        let mut size = data.len() as u32;
        let r = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                APPROVED,
                NAME,
                RRF_RT_REG_BINARY,
                None,
                Some(data.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        r != ERROR_SUCCESS || size == 0 || data[0] & 1 == 0
    }

    pub fn set_enabled(on: bool) -> std::io::Result<()> {
        if !on {
            let r = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME) };
            return if r == ERROR_FILE_NOT_FOUND { Ok(()) } else { check(r) };
        }
        let cmd = format!("\"{}\" {}", super::exe_path()?.display(), super::HIDDEN_ARG);
        let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
        check(unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN,
                NAME,
                REG_SZ.0,
                Some(wide.as_ptr().cast()),
                (wide.len() * 2) as u32,
            )
        })?;
        // Bỏ dấu "đã tắt" của Task Manager (nếu có) để mục khởi động chạy thật.
        let _ = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, APPROVED, NAME) };
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::fs;
    use std::path::PathBuf;

    /// Trùng `BUNDLE_ID` trong build-macos.sh.
    const LABEL: &str = "dev.switch-sound.SwitchSound";

    fn plist() -> Option<PathBuf> {
        dirs::home_dir().map(|h| h.join("Library/LaunchAgents").join(format!("{LABEL}.plist")))
    }

    fn xml_escape(s: &str) -> String {
        s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
    }

    pub fn is_enabled() -> bool {
        plist().is_some_and(|p| p.exists())
    }

    pub fn set_enabled(on: bool) -> std::io::Result<()> {
        let path = plist().ok_or_else(|| std::io::Error::other("không tìm thấy thư mục nhà"))?;
        if !on {
            return match fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        let exe = super::exe_path()?;
        // Chỉ ghi file, không `launchctl load` (RunAtLoad sẽ mở thêm một bản ngay lúc này).
        let text = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
    <string>{arg}</string>
  </array>
  <key>RunAtLoad</key><true/>
  <key>ProcessType</key><string>Interactive</string>
</dict>
</plist>
"#,
            exe = xml_escape(&exe.to_string_lossy()),
            arg = super::HIDDEN_ARG,
        );
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(&path, text)
    }
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
mod imp {
    pub fn is_enabled() -> bool {
        false
    }
    pub fn set_enabled(_on: bool) -> std::io::Result<()> {
        Err(std::io::Error::other("hệ điều hành này chưa hỗ trợ"))
    }
}

pub use imp::{is_enabled, set_enabled};
