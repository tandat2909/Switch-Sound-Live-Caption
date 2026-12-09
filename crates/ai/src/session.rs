//! Phiên hội thoại nhiều lượt. App luôn giữ toàn bộ lịch sử (nguồn chính) và gửi dạng hội thoại.
//!
//! - Claude (Anthropic): dùng Message Threads (beta) — server giữ hội thoại ngắn hạn (khoảng 5 phút,
//!   tối đa 1 giờ), lượt sau chỉ gửi tin mới; kèm bộ đệm tự động (`cache_control`) để phần phụ đề
//!   đã gửi được đọc lại với giá rẻ. Thread hết hạn / không dùng được thì gửi lại toàn bộ từ lịch sử.
//!   Lịch sử bị sửa (VD sửa câu trả lời cũ, đổi phụ đề) không còn nối tiếp được thì tạo thread mới.
//! - Nhà cung cấp khác: gửi đủ lịch sử mỗi lượt (API Chat Completions không giữ phiên).

use serde_json::json;

use crate::{anthropic, chat, Adapter, AiError, ChatRequest, Endpoint, Message, Role};

#[derive(Debug, Default)]
pub struct ChatSession {
    /// Response id gần nhất của thread (None: chưa có / không nối tiếp được).
    prev_id: Option<String>,
    /// Những tin thread trên server đang giữ (kể cả câu trả lời cuối).
    sent: Vec<Message>,
    /// Thread không dùng được cho cuộc hội thoại này: gửi đủ lịch sử, không thread.
    threads_off: bool,
    /// System prompt của thread hiện tại (đổi thì phải tạo thread mới).
    system: String,
}

fn debug(msg: impl FnOnce() -> String) {
    if std::env::var_os("SWITCH_SOUND_DEBUG").is_some() {
        eprintln!("ai session: {}", msg());
    }
}

fn same(a: &Message, b: &Message) -> bool {
    a.role == b.role && a.content == b.content
}

impl ChatSession {
    pub fn new() -> Self {
        Self::default()
    }

    /// Bỏ thread hiện tại (cuộc trò chuyện mới).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Lượt gửi kế tiếp có nối tiếp thread được không (lịch sử `want` bắt đầu đúng bằng những gì đã gửi).
    fn can_continue(&self, system: &str, want: &[Message]) -> bool {
        self.prev_id.is_some()
            && self.system == system
            && want.len() > self.sent.len()
            && self.sent.iter().zip(want).all(|(a, b)| same(a, b))
            && want[self.sent.len()].role == Role::User
    }

    /// Gửi cả cuộc hội thoại `want` (kết thúc bằng tin của người dùng), trả về câu trả lời.
    pub fn send(&mut self, ep: &Endpoint, system: &str, want: &[Message], max_tokens: u32) -> Result<String, AiError> {
        if ep.adapter != Adapter::Anthropic {
            let req = ChatRequest {
                system: Some(system.to_string()),
                messages: want.to_vec(),
                temperature: Some(0.3),
                max_tokens: Some(max_tokens),
                json: false,
            };
            return chat(ep, &req, None);
        }
        let mut reply = None;
        let mut replayed = false;
        if !self.threads_off && self.can_continue(system, want) {
            let tail = &want[self.sent.len()..];
            debug(|| format!("thread continue {} (+{} tin)", self.prev_id.as_deref().unwrap_or("?"), tail.len()));
            let thread = json!({"type": "continue", "previous_message_id": self.prev_id.clone().unwrap_or_default()});
            match anthropic::send(ep, None, tail, max_tokens, Some(thread)) {
                Ok(r) => reply = Some(r),
                Err(e) => match anthropic::error_code(&e).as_deref() {
                    Some(c @ ("thread_not_found" | "thread_already_continued" | "thread_continue_in_flight")) => {
                        debug(|| format!("{c}: gửi lại toàn bộ"));
                        replayed = true;
                    }
                    Some("thread_unsupported_request") => self.threads_off = true,
                    _ => return Err(e),
                },
            }
        }
        if reply.is_none() && !self.threads_off {
            // Lượt đầu, hoặc gửi lại toàn bộ: tạo thread mới.
            debug(|| format!("thread create ({} tin)", want.len()));
            match anthropic::send(ep, Some(system), want, max_tokens, Some(json!({"type": "create"}))) {
                Ok(r) => reply = Some(r),
                Err(e) => match anthropic::error_code(&e).as_deref() {
                    Some("thread_unsupported_request") => self.threads_off = true,
                    // Vừa gửi lại mà vẫn không giữ được thread: hội thoại này đi không thread.
                    Some("thread_not_found") if replayed => self.threads_off = true,
                    _ => return Err(e),
                },
            }
        }
        if reply.is_none() {
            debug(|| format!("không dùng thread: gửi đủ {} tin", want.len()));
        }
        let r = match reply {
            Some(r) => r,
            None => anthropic::send(ep, Some(system), want, max_tokens, None)?,
        };
        if r.stop_reason == "refusal" {
            // Không nối tiếp thread sau khi model từ chối.
            self.prev_id = None;
            self.sent.clear();
            return Err(AiError::Refused);
        }
        if self.threads_off || r.id.is_empty() {
            self.prev_id = None;
            self.sent.clear();
        } else {
            self.prev_id = Some(r.id.clone());
            self.sent = want.to_vec();
            self.sent.push(Message::assistant(r.text.clone()));
            self.system = system.to_string();
        }
        Ok(r.text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::mock::serve_seq;

    fn ep(base: &str) -> Endpoint {
        Endpoint {
            adapter: Adapter::Anthropic,
            base_url: format!("{base}/v1"),
            api_key: Some("ak".into()),
            model: "claude-haiku-5-5".into(),
            ..Default::default()
        }
    }

    fn ok(id: &str, text: &str) -> (u16, String) {
        (200, format!(r#"{{"id":"{id}","stop_reason":"end_turn","content":[{{"type":"text","text":"{text}"}}]}}"#))
    }

    fn body(req: &str) -> serde_json::Value {
        serde_json::from_str(&req[req.find("\r\n\r\n").unwrap() + 4..]).unwrap()
    }

    #[test]
    fn create_continue_and_replay() {
        let not_found =
            (404, r#"{"type":"error","error":{"type":"not_found_error","details":{"error_code":"thread_not_found"}}}"#.to_string());
        let m = serve_seq(vec![ok("msg_1", "A1"), ok("msg_2", "A2"), not_found, ok("msg_3", "A3")]);
        let e = ep(&m.base);
        let mut s = ChatSession::new();
        let mut hist = vec![Message::user("Transcript + Q1")];

        // Lượt 1: tạo thread, gửi system + toàn bộ, bật bộ đệm.
        assert_eq!(s.send(&e, "SYS", &hist, 1000).unwrap(), "A1");
        let r1 = m.request();
        assert!(r1.contains("anthropic-beta: message-threads-2026-08-12"));
        let b1 = body(&r1);
        assert_eq!(b1["thread"]["type"], "create");
        assert_eq!(b1["system"], "SYS");
        assert_eq!(b1["cache_control"]["type"], "ephemeral");
        assert!(b1.get("temperature").is_none());

        // Lượt 2: nối tiếp, chỉ gửi tin mới, không system.
        hist.push(Message::assistant("A1"));
        hist.push(Message::user("Q2"));
        assert_eq!(s.send(&e, "SYS", &hist, 1000).unwrap(), "A2");
        let b2 = body(&m.request());
        assert_eq!(b2["thread"]["type"], "continue");
        assert_eq!(b2["thread"]["previous_message_id"], "msg_1");
        assert_eq!(b2["messages"].as_array().unwrap().len(), 1);
        assert!(b2.get("system").is_none());

        // Lượt 3: thread hết hạn (404) -> gửi lại toàn bộ trong thread mới.
        hist.push(Message::assistant("A2"));
        hist.push(Message::user("Q3"));
        assert_eq!(s.send(&e, "SYS", &hist, 1000).unwrap(), "A3");
        let b3 = body(&m.request());
        assert_eq!(b3["thread"]["type"], "continue");
        let b4 = body(&m.request());
        assert_eq!(b4["thread"]["type"], "create");
        assert_eq!(b4["messages"].as_array().unwrap().len(), 5);
    }

    #[test]
    fn edited_history_starts_new_thread() {
        let m = serve_seq(vec![ok("msg_1", "A1"), ok("msg_2", "A2")]);
        let e = ep(&m.base);
        let mut s = ChatSession::new();
        s.send(&e, "SYS", &[Message::user("Q1")], 1000).unwrap();
        m.request();
        // Người dùng sửa câu trả lời A1 -> lịch sử khác thread -> tạo thread mới với đủ lịch sử.
        let hist = vec![Message::user("Q1"), Message::assistant("A1 đã sửa"), Message::user("Q2")];
        s.send(&e, "SYS", &hist, 1000).unwrap();
        let b = body(&m.request());
        assert_eq!(b["thread"]["type"], "create");
        assert_eq!(b["messages"][1]["content"], "A1 đã sửa");
    }
}
