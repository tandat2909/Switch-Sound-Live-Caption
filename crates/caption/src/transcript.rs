//! Bản ghi phụ đề: các câu kèm thời gian; xuất văn bản (.txt) và phụ đề (.srt).

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, Local};

#[derive(Debug, Clone)]
pub struct Line {
    pub start: SystemTime,
    pub end: SystemTime,
    pub lang: String,
    pub text: String,
    pub translation: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Transcript {
    pub title: String,
    pub started: SystemTime,
    pub lines: Vec<Line>,
}

pub fn clock(t: SystemTime) -> String {
    DateTime::<Local>::from(t).format("%H:%M:%S").to_string()
}

fn srt_time(t: SystemTime, base: SystemTime) -> String {
    let ms = t.duration_since(base).unwrap_or_default().as_millis();
    format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

impl Transcript {
    pub fn new(title: impl Into<String>) -> Self {
        Self { title: title.into(), started: SystemTime::now(), lines: Vec::new() }
    }

    /// Văn bản để sao chép / lưu .txt: "[14:03:21] câu" và dòng dịch "→ ...".
    pub fn to_text(&self) -> String {
        let mut s = format!(
            "{} — {}\n\n",
            self.title,
            DateTime::<Local>::from(self.started).format("%d/%m/%Y %H:%M")
        );
        for l in &self.lines {
            s.push_str(&format!("[{}] {}\n", clock(l.start), l.text));
            if let Some(t) = l.translation.as_deref().filter(|t| !t.is_empty()) {
                s.push_str(&format!("           → {t}\n"));
            }
        }
        s
    }

    /// Phụ đề .srt, mốc thời gian tính từ lúc bật phụ đề. Có bản dịch thì để dòng thứ hai.
    pub fn to_srt(&self) -> String {
        let mut s = String::new();
        for (i, l) in self.lines.iter().enumerate() {
            let end = if l.end > l.start { l.end } else { l.start + std::time::Duration::from_secs(2) };
            s.push_str(&format!(
                "{}\n{} --> {}\n{}\n",
                i + 1,
                srt_time(l.start, self.started),
                srt_time(end, self.started),
                l.text
            ));
            if let Some(t) = l.translation.as_deref().filter(|t| !t.is_empty()) {
                s.push_str(t);
                s.push('\n');
            }
            s.push('\n');
        }
        s
    }

    /// Lưu cả .txt và .srt vào `dir`, trả về đường dẫn file .txt.
    pub fn save(&self, dir: &Path) -> std::io::Result<PathBuf> {
        std::fs::create_dir_all(dir)?;
        let stamp = DateTime::<Local>::from(self.started).format("%Y-%m-%d %H-%M-%S");
        let safe: String = self
            .title
            .chars()
            .map(|c| if c.is_alphanumeric() || c == ' ' || c == '#' || c == '-' { c } else { '_' })
            .collect();
        let base = dir.join(format!("Phụ đề {} {stamp}", safe.trim()));
        let txt = base.with_extension("txt");
        std::fs::write(&txt, self.to_text())?;
        std::fs::write(base.with_extension("srt"), self.to_srt())?;
        Ok(txt)
    }
}

/// Thư mục lưu mặc định: ~/Documents/Switch Sound (theo XDG nếu có).
pub fn default_save_dir() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let docs = std::fs::read_to_string(home.join(".config/user-dirs.dirs"))
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("XDG_DOCUMENTS_DIR="))
                .map(|v| v.trim_matches('"').replace("$HOME", &home.to_string_lossy()))
        })
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("Documents"));
    docs.join("Switch Sound")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn exports_text_and_srt() {
        let mut t = Transcript::new("Chrome #2");
        let s = t.started;
        t.lines.push(Line {
            start: s + Duration::from_millis(1500),
            end: s + Duration::from_millis(4200),
            lang: "en".into(),
            text: "Hello world".into(),
            translation: Some("Xin chào thế giới".into()),
        });
        let txt = t.to_text();
        assert!(txt.contains("] Hello world\n"));
        assert!(txt.contains("→ Xin chào thế giới"));
        let srt = t.to_srt();
        assert!(srt.starts_with("1\n00:00:01,500 --> 00:00:04,200\nHello world\nXin chào thế giới\n"));
    }
}
