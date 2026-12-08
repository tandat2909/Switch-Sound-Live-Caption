//! Ghép phiên SMTC với luồng âm thanh (thuần Rust, có test chạy trên Linux).

/// `SourceAppUserModelId` của phiên SMTC có thuộc về exe của luồng (`chrome.exe`) không.
///
/// AUMID có nhiều dạng: tên exe (`Spotify.exe`), tên ngắn (`Chrome`, `MSEdge`), AUMID của
/// app đóng gói (`SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify`), đường dẫn đầy đủ.
/// Firefox dùng mã băm (`308046B0AF4A39CB`) nên không ghép được.
pub fn app_matches(aumid: &str, binary: &str) -> bool {
    let a = aumid.trim().to_ascii_lowercase();
    let b = binary.trim().to_ascii_lowercase();
    let stem = b.strip_suffix(".exe").unwrap_or(&b);
    if a.is_empty() || stem.is_empty() {
        return false;
    }
    let file = a.rsplit(['\\', '/']).next().unwrap_or(&a);
    let file_stem = file.strip_suffix(".exe").unwrap_or(file);
    if file_stem == stem {
        return true;
    }
    // App đóng gói: "Publisher.Package_hash!AppId".
    if let Some((_, app_id)) = a.split_once('!') {
        if app_id == stem || app_id.rsplit('.').next() == Some(stem) {
            return true;
        }
    }
    false
}

/// Tên file ảnh bìa ổn định cho một bài (FNV-1a của app + tên bài + ca sĩ + album).
pub fn art_key(app: &str, title: &str, artist: &str, album: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for part in [app, title, artist, album] {
        for b in part.bytes().chain([0u8]) {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    }
    format!("{h:016x}")
}

/// Đuôi file ảnh theo vài byte đầu (PNG / JPEG / BMP / GIF), mặc định jpg.
pub fn image_ext(bytes: &[u8]) -> &'static str {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => "png",
        [b'B', b'M', ..] => "bmp",
        [b'G', b'I', b'F', ..] => "gif",
        _ => "jpg",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_common_aumids() {
        assert!(app_matches("Spotify.exe", "Spotify.exe"));
        assert!(app_matches("Chrome", "chrome.exe"));
        assert!(app_matches("MSEdge", "msedge.exe"));
        assert!(app_matches("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify", "Spotify.exe"));
        assert!(app_matches(r"C:\Program Files\VideoLAN\VLC\vlc.exe", "vlc.exe"));
        assert!(!app_matches("308046B0AF4A39CB", "firefox.exe"));
        assert!(!app_matches("Chrome", "msedge.exe"));
        assert!(!app_matches("", "chrome.exe"));
        assert!(!app_matches("Chrome", ""));
    }

    #[test]
    fn art_key_and_ext() {
        assert_eq!(art_key("a", "b", "", ""), art_key("a", "b", "", ""));
        assert_ne!(art_key("a", "b", "", ""), art_key("ab", "", "", ""));
        assert_eq!(image_ext(&[0x89, b'P', b'N', b'G', 0]), "png");
        assert_eq!(image_ext(&[0xff, 0xd8, 0xff]), "jpg");
    }
}
