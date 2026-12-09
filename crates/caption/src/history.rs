//! Lịch sử phụ đề: mỗi lần bật phụ đề (hoặc sau khi xoá) là một phiên, lưu câu gốc và bản dịch
//! vào SQLite (`history.db` cạnh thư mục model). Xuất Markdown dạng hội thoại.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Local};
use rusqlite::{params, Connection, OptionalExtension};
use switch_sound_core::t;

use crate::transcript::Line;

pub type Result<T> = std::result::Result<T, String>;

fn err(e: rusqlite::Error) -> String {
    e.to_string()
}

/// Linux: ~/.local/share/switch-sound/history.db; Windows: %LOCALAPPDATA%\switch-sound;
/// macOS: ~/Library/Application Support/switch-sound.
pub fn db_path() -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(|| PathBuf::from(".")).join("switch-sound").join("history.db")
}

pub fn to_ms(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

pub fn from_ms(ms: i64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(ms.max(0) as u64)
}

/// Một phiên trong danh sách.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionInfo {
    pub id: i64,
    pub source: String,
    pub model: String,
    pub translate_to: Option<String>,
    pub started: i64,
    pub ended: Option<i64>,
    pub lines: i64,
    /// Câu đầu tiên, để xem nhanh.
    pub preview: String,
}

/// Một câu của phiên.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub idx: i64,
    pub start: i64,
    pub end: i64,
    pub lang: String,
    pub text: String,
    pub translation: Option<String>,
    /// `translation` là thông báo lỗi dịch, không phải bản dịch.
    pub failed: bool,
}

pub struct History {
    conn: Connection,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sessions (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    source       TEXT NOT NULL,
    model        TEXT NOT NULL DEFAULT '',
    translate_to TEXT,
    started      INTEGER NOT NULL,
    ended        INTEGER
);
CREATE TABLE IF NOT EXISTS lines (
    session_id   INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    idx          INTEGER NOT NULL,
    start        INTEGER NOT NULL,
    end          INTEGER NOT NULL,
    lang         TEXT NOT NULL DEFAULT '',
    text         TEXT NOT NULL,
    translation  TEXT,
    failed       INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (session_id, idx)
);
CREATE INDEX IF NOT EXISTS sessions_started ON sessions(started DESC);
PRAGMA user_version = 1;
";

impl History {
    /// Mở (tạo nếu chưa có) cơ sở dữ liệu ở `path`.
    pub fn open(path: &Path) -> Result<History> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        Self::init(Connection::open(path).map_err(err)?)
    }

    pub fn open_default() -> Result<History> {
        Self::open(&db_path())
    }

    /// Cơ sở dữ liệu trong RAM (test).
    pub fn in_memory() -> Result<History> {
        Self::init(Connection::open_in_memory().map_err(err)?)
    }

    fn init(conn: Connection) -> Result<History> {
        // WAL: ghi từng câu nhanh, đọc danh sách không chặn ghi.
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
        conn.pragma_update(None, "synchronous", "NORMAL").map_err(err)?;
        conn.pragma_update(None, "foreign_keys", "ON").map_err(err)?;
        conn.execute_batch(SCHEMA).map_err(err)?;
        Ok(History { conn })
    }

    /// Tạo phiên mới, trả về id.
    pub fn start_session(&self, source: &str, model: &str, translate_to: Option<&str>, started: SystemTime) -> Result<i64> {
        self.conn
            .execute(
                "INSERT INTO sessions (source, model, translate_to, started) VALUES (?1, ?2, ?3, ?4)",
                params![source, model, translate_to, to_ms(started)],
            )
            .map_err(err)?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Thêm (hoặc thay) câu `idx` của phiên; cập nhật thời điểm kết thúc phiên.
    pub fn add_line(&self, session: i64, idx: usize, line: &Line) -> Result<()> {
        let end = to_ms(line.end.max(line.start));
        self.conn
            .execute(
                "INSERT INTO lines (session_id, idx, start, end, lang, text, translation)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(session_id, idx) DO UPDATE SET
                    start = excluded.start, end = excluded.end, lang = excluded.lang, text = excluded.text",
                params![session, idx as i64, to_ms(line.start), end, line.lang, line.text, line.translation],
            )
            .map_err(err)?;
        self.conn
            .execute("UPDATE sessions SET ended = max(coalesce(ended, 0), ?2) WHERE id = ?1", params![session, end])
            .map_err(err)?;
        Ok(())
    }

    /// Ghi bản dịch (hoặc thông báo lỗi dịch) cho câu `idx`.
    pub fn set_translation(&self, session: i64, idx: usize, text: &str, failed: bool) -> Result<()> {
        self.conn
            .execute(
                "UPDATE lines SET translation = ?3, failed = ?4 WHERE session_id = ?1 AND idx = ?2",
                params![session, idx as i64, text, failed],
            )
            .map_err(err)?;
        Ok(())
    }

    /// Ngôn ngữ dịch của phiên (đổi giữa chừng thì lấy cái mới nhất).
    pub fn set_translate_to(&self, session: i64, code: Option<&str>) -> Result<()> {
        if let Some(code) = code {
            self.conn
                .execute("UPDATE sessions SET translate_to = ?2 WHERE id = ?1", params![session, code])
                .map_err(err)?;
        }
        Ok(())
    }

    /// Danh sách phiên mới nhất trước. `query` rỗng = tất cả; có chữ thì lọc theo tên nguồn,
    /// câu gốc hoặc bản dịch (không phân biệt hoa thường với chữ ASCII).
    pub fn sessions(&self, query: &str, limit: usize) -> Result<Vec<SessionInfo>> {
        let q = query.trim();
        let like = format!("%{}%", q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
        let mut st = self
            .conn
            .prepare(
                "SELECT s.id, s.source, s.model, s.translate_to, s.started, s.ended,
                        (SELECT count(*) FROM lines l WHERE l.session_id = s.id),
                        coalesce((SELECT l.text FROM lines l WHERE l.session_id = s.id ORDER BY l.idx LIMIT 1), '')
                 FROM sessions s
                 WHERE ?1 = '' OR s.source LIKE ?2 ESCAPE '\\'
                    OR EXISTS (SELECT 1 FROM lines l WHERE l.session_id = s.id
                               AND (l.text LIKE ?2 ESCAPE '\\' OR l.translation LIKE ?2 ESCAPE '\\'))
                 ORDER BY s.started DESC, s.id DESC
                 LIMIT ?3",
            )
            .map_err(err)?;
        let rows = st
            .query_map(params![q, like, limit as i64], |r| {
                Ok(SessionInfo {
                    id: r.get(0)?,
                    source: r.get(1)?,
                    model: r.get(2)?,
                    translate_to: r.get(3)?,
                    started: r.get(4)?,
                    ended: r.get(5)?,
                    lines: r.get(6)?,
                    preview: r.get(7)?,
                })
            })
            .map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    pub fn session(&self, id: i64) -> Result<Option<SessionInfo>> {
        let mut st = self
            .conn
            .prepare(
                "SELECT s.id, s.source, s.model, s.translate_to, s.started, s.ended,
                        (SELECT count(*) FROM lines l WHERE l.session_id = s.id),
                        coalesce((SELECT l.text FROM lines l WHERE l.session_id = s.id ORDER BY l.idx LIMIT 1), '')
                 FROM sessions s WHERE s.id = ?1",
            )
            .map_err(err)?;
        st.query_row(params![id], |r| {
            Ok(SessionInfo {
                id: r.get(0)?,
                source: r.get(1)?,
                model: r.get(2)?,
                translate_to: r.get(3)?,
                started: r.get(4)?,
                ended: r.get(5)?,
                lines: r.get(6)?,
                preview: r.get(7)?,
            })
        })
        .optional()
        .map_err(err)
    }

    /// Các câu của phiên theo thứ tự.
    pub fn messages(&self, session: i64) -> Result<Vec<Message>> {
        let mut st = self
            .conn
            .prepare(
                "SELECT idx, start, end, lang, text, translation, failed FROM lines
                 WHERE session_id = ?1 ORDER BY idx",
            )
            .map_err(err)?;
        let rows = st
            .query_map(params![session], |r| {
                Ok(Message {
                    idx: r.get(0)?,
                    start: r.get(1)?,
                    end: r.get(2)?,
                    lang: r.get(3)?,
                    text: r.get(4)?,
                    translation: r.get(5)?,
                    failed: r.get(6)?,
                })
            })
            .map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    pub fn delete_session(&self, id: i64) -> Result<()> {
        self.conn.execute("DELETE FROM lines WHERE session_id = ?1", params![id]).map_err(err)?;
        self.conn.execute("DELETE FROM sessions WHERE id = ?1", params![id]).map_err(err)?;
        Ok(())
    }
}

fn local(ms: i64) -> DateTime<Local> {
    DateTime::<Local>::from(from_ms(ms))
}

/// Markdown dạng hội thoại: mỗi câu là một tin nhắn (câu gốc), bản dịch là tin trả lời ngay dưới.
pub fn to_markdown(s: &SessionInfo, msgs: &[Message]) -> String {
    let mut out = format!("# {}\n\n", s.source);
    let start = local(s.started);
    let mut meta = vec![t!("**Bắt đầu:** {}", start.format("%d/%m/%Y %H:%M:%S"))];
    if let Some(e) = s.ended {
        meta.push(t!("**Kết thúc:** {}", local(e).format("%H:%M:%S")));
    }
    if !s.model.is_empty() {
        meta.push(t!("**Model:** {}", s.model));
    }
    if let Some(tl) = s.translate_to.as_deref() {
        meta.push(t!("**Dịch sang:** {}", tl));
    }
    meta.push(t!("**Số câu:** {}", msgs.len()));
    out.push_str(&meta.join("  \n"));
    out.push_str("\n\n---\n\n");

    let mut day = String::new();
    for m in msgs {
        let d = local(m.start);
        let this_day = d.format("%d/%m/%Y").to_string();
        if this_day != day {
            out.push_str(&format!("### {this_day}\n\n"));
            day = this_day;
        }
        let lang = if m.lang.is_empty() { String::new() } else { format!(" · {}", m.lang) };
        out.push_str(&format!("**🗣 {}**{} · `{}`\n", s.source, lang, d.format("%H:%M:%S")));
        out.push_str(&quote(&m.text));
        if let Some(tr) = m.translation.as_deref().filter(|t| !t.is_empty()) {
            if m.failed {
                out.push_str(&format!("\n*{}*\n", t!("Dịch lỗi: {}", tr)));
            } else {
                let to = s.translate_to.as_deref().map(|c| format!(" · {c}")).unwrap_or_default();
                out.push_str(&format!("\n**🌐 {}**{}\n", t!("Bản dịch"), to));
                out.push_str(&quote(tr));
            }
        }
        out.push('\n');
    }
    out
}

fn quote(text: &str) -> String {
    let mut s: String = text.lines().map(|l| format!("> {l}\n")).collect();
    if s.is_empty() {
        s.push_str(">\n");
    }
    s
}

/// Tên file .md cho phiên.
pub fn file_name(s: &SessionInfo) -> String {
    let safe: String = s
        .source
        .chars()
        .map(|c| if c.is_alphanumeric() || c == ' ' || c == '#' || c == '-' { c } else { '_' })
        .collect();
    format!("{} {} {}.md", t!("Lịch sử"), safe.trim(), local(s.started).format("%Y-%m-%d %H-%M-%S"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(sec: u64, text: &str) -> Line {
        let t = UNIX_EPOCH + Duration::from_secs(1_800_000_000 + sec);
        Line { start: t, end: t + Duration::from_secs(2), lang: "vi".into(), text: text.into(), translation: None }
    }

    #[test]
    fn sessions_lines_translation_and_delete() {
        let h = History::in_memory().unwrap();
        let a = h.start_session("YouTube", "zipformer", Some("en"), from_ms(1_800_000_000_000)).unwrap();
        let b = h.start_session("Spotify", "whisper", None, from_ms(1_800_000_100_000)).unwrap();
        h.add_line(a, 0, &line(0, "Xin chào")).unwrap();
        h.add_line(a, 1, &line(5, "Hôm nay trời đẹp")).unwrap();
        h.set_translation(a, 0, "Hello", false).unwrap();
        h.set_translation(a, 1, "timeout", true).unwrap();
        // Câu được chốt lại (cùng idx) thì thay chữ, giữ bản dịch.
        h.add_line(a, 0, &line(0, "Xin chào bạn")).unwrap();

        let all = h.sessions("", 100).unwrap();
        assert_eq!(all.iter().map(|s| s.id).collect::<Vec<_>>(), vec![b, a]);
        let sa = &all[1];
        assert_eq!((sa.lines, sa.preview.as_str()), (2, "Xin chào bạn"));
        assert_eq!(sa.ended, Some(1_800_000_007_000));

        let m = h.messages(a).unwrap();
        assert_eq!(m[0].translation.as_deref(), Some("Hello"));
        assert!(!m[0].failed && m[1].failed);

        assert_eq!(h.sessions("trời", 100).unwrap().iter().map(|s| s.id).collect::<Vec<_>>(), vec![a]);
        assert_eq!(h.sessions("hello", 100).unwrap().len(), 1);
        assert_eq!(h.sessions("spot", 100).unwrap()[0].id, b);
        assert!(h.sessions("100%", 100).unwrap().is_empty());

        h.delete_session(a).unwrap();
        assert!(h.messages(a).unwrap().is_empty());
        assert!(h.session(a).unwrap().is_none());
        assert_eq!(h.sessions("", 100).unwrap().len(), 1);
    }

    #[test]
    fn markdown_chat() {
        let h = History::in_memory().unwrap();
        let a = h.start_session("YouTube", "zipformer", Some("en"), from_ms(1_800_000_000_000)).unwrap();
        h.add_line(a, 0, &line(0, "Xin chào")).unwrap();
        h.set_translation(a, 0, "Hello", false).unwrap();
        h.add_line(a, 1, &line(3, "Tạm biệt")).unwrap();
        let s = h.session(a).unwrap().unwrap();
        let md = to_markdown(&s, &h.messages(a).unwrap());
        assert!(md.starts_with("# YouTube\n"));
        assert!(md.contains("> Xin chào\n"));
        assert!(md.contains("> Hello\n"));
        assert!(md.contains("> Tạm biệt\n"));
        assert!(md.find("Xin chào").unwrap() < md.find("Hello").unwrap());
        assert!(file_name(&s).ends_with(".md"));
    }
}
