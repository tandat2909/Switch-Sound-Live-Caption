//! Adapter Anthropic (Claude) Messages API: `POST /messages`, `GET /models`.

use serde_json::{json, Value};

use crate::http::{agent, parse, read_json, read_sse, url, with_headers};
use crate::{AiError, ChatRequest, Endpoint, OnToken, Role};

const VERSION: &str = "2023-06-01";
const DEFAULT_MAX_TOKENS: u32 = 4096;

fn auth(req: ureq::Request, ep: &Endpoint) -> Result<ureq::Request, AiError> {
    let key = ep.api_key.as_deref().filter(|k| !k.is_empty()).ok_or(AiError::MissingKey)?;
    Ok(with_headers(req, ep).set("x-api-key", key).set("anthropic-version", VERSION))
}

pub fn list_models(ep: &Endpoint) -> Result<Vec<String>, AiError> {
    let resp = auth(agent(ep).get(&url(&ep.base_url, "models?limit=100")), ep)?.call()?;
    let v = read_json(resp)?;
    Ok(v["data"]
        .as_array()
        .map(|a| a.iter().filter_map(|m| m["id"].as_str().map(str::to_string)).collect())
        .unwrap_or_default())
}

fn body(ep: &Endpoint, req: &ChatRequest, stream: bool) -> Value {
    let msgs: Vec<Value> = req
        .messages
        .iter()
        .map(|m| {
            let role = match m.role {
                Role::User => "user",
                Role::Assistant => "assistant",
            };
            json!({"role": role, "content": m.content})
        })
        .collect();
    let mut b = json!({
        "model": ep.model,
        "max_tokens": req.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS),
        "messages": msgs,
        "stream": stream,
    });
    if let Some(s) = req.system.as_deref().filter(|s| !s.is_empty()) {
        b["system"] = json!(s);
    }
    if let Some(t) = req.temperature {
        b["temperature"] = json!(t);
    }
    b
}

pub fn chat(ep: &Endpoint, req: &ChatRequest, on_token: Option<OnToken<'_>>) -> Result<String, AiError> {
    let stream = on_token.is_some();
    let resp = auth(agent(ep).post(&url(&ep.base_url, "messages")), ep)?.send_json(body(ep, req, stream))?;
    match on_token {
        None => {
            let v = read_json(resp)?;
            let text: String = v["content"]
                .as_array()
                .map(|a| a.iter().filter_map(|c| c["text"].as_str()).collect())
                .unwrap_or_default();
            Ok(text)
        }
        Some(cb) => {
            let mut out = String::new();
            read_sse(resp.into_reader(), |event, d| {
                let v = parse(d)?;
                let kind = event.unwrap_or_else(|| v["type"].as_str().unwrap_or_default());
                match kind {
                    "content_block_delta" => {
                        if let Some(t) = v["delta"]["text"].as_str() {
                            cb(t);
                            out.push_str(t);
                        }
                    }
                    "error" => {
                        return Err(AiError::Http { status: 500, body: v.to_string() });
                    }
                    _ => {}
                }
                Ok(())
            })?;
            Ok(out)
        }
    }
}

/// Kết quả một lượt gửi có thread / bộ đệm (dùng trong `session`).
pub(crate) struct Reply {
    pub text: String,
    pub id: String,
    pub stop_reason: String,
}

/// Beta Message Threads: server giữ cuộc hội thoại một thời gian ngắn, lượt sau chỉ gửi tin mới.
pub(crate) const THREADS_BETA: &str = "message-threads-2026-08-12";

/// Gửi không streaming, luôn bật bộ đệm tự động (`cache_control` cấp cao nhất: phần đầu hội thoại
/// đã gửi được đọc lại từ bộ đệm, giá rẻ hơn nhiều). `thread`: `{"type":"create"}` hoặc
/// `{"type":"continue","previous_message_id":…}`; lượt continue không được gửi `system`.
pub(crate) fn send(
    ep: &Endpoint,
    system: Option<&str>,
    messages: &[crate::Message],
    max_tokens: u32,
    thread: Option<Value>,
) -> Result<Reply, AiError> {
    let msgs: Vec<Value> = messages
        .iter()
        .map(|m| {
            let role = match m.role {
                Role::User => "user",
                Role::Assistant => "assistant",
            };
            json!({"role": role, "content": m.content})
        })
        .collect();
    let mut b = json!({
        "model": ep.model,
        "max_tokens": max_tokens,
        "messages": msgs,
        "cache_control": {"type": "ephemeral"},
    });
    if let Some(s) = system.filter(|s| !s.is_empty()) {
        b["system"] = json!(s);
    }
    let mut req = auth(agent(ep).post(&url(&ep.base_url, "messages")), ep)?;
    if let Some(t) = thread {
        b["thread"] = t;
        req = req.set("anthropic-beta", THREADS_BETA);
    }
    let v = read_json(req.send_json(b)?)?;
    let text: String = v["content"]
        .as_array()
        .map(|a| a.iter().filter(|c| c["type"] == "text").filter_map(|c| c["text"].as_str()).collect())
        .unwrap_or_default();
    Ok(Reply {
        text,
        id: v["id"].as_str().unwrap_or_default().to_string(),
        stop_reason: v["stop_reason"].as_str().unwrap_or_default().to_string(),
    })
}

/// `error.details.error_code` trong body lỗi của API (VD "thread_not_found").
pub(crate) fn error_code(e: &AiError) -> Option<String> {
    let AiError::Http { body, .. } = e else { return None };
    let v: Value = serde_json::from_str(body).ok()?;
    v["error"]["details"]["error_code"].as_str().map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::mock::serve;
    use crate::{Adapter, Message};

    fn ep(base: &str) -> Endpoint {
        Endpoint {
            adapter: Adapter::Anthropic,
            base_url: format!("{base}/v1"),
            api_key: Some("ak".into()),
            model: "claude-haiku-5-5".into(),
            ..Default::default()
        }
    }

    #[test]
    fn non_stream_headers_and_system() {
        let m = serve(200, "application/json", r#"{"content":[{"type":"text","text":"Chào"},{"type":"text","text":" bạn"}]}"#);
        let req = ChatRequest { system: Some("S".into()), messages: vec![Message::user("hi")], ..Default::default() };
        assert_eq!(chat(&ep(&m.base), &req, None).unwrap(), "Chào bạn");
        let r = m.request();
        assert!(r.starts_with("POST /v1/messages"));
        assert!(r.contains("x-api-key: ak") && r.contains("anthropic-version: 2023-06-01"));
        assert!(r.contains(r#""system":"S""#) && r.contains(r#""max_tokens":4096"#));
    }

    #[test]
    fn claude_never_gets_temperature() {
        // Claude đời mới trả 400 "`temperature` is deprecated for this model".
        let m = serve(200, "application/json", r#"{"content":[{"type":"text","text":"OK"}]}"#);
        let req = ChatRequest { messages: vec![Message::user("hi")], temperature: Some(0.2), ..Default::default() };
        assert_eq!(crate::chat(&ep(&m.base), &req, None).unwrap(), "OK");
        assert!(!m.request().contains("temperature"));
    }

    #[test]
    fn stream_deltas() {
        let sse = "event: message_start\ndata: {\"type\":\"message_start\"}\n\n\
event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Xin\"}}\n\n\
event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\" chào\"}}\n\n\
event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
        let m = serve(200, "text/event-stream", sse);
        let mut parts = Vec::new();
        let mut cb = |t: &str| parts.push(t.to_string());
        let out = chat(&ep(&m.base), &ChatRequest { messages: vec![Message::user("x")], ..Default::default() }, Some(&mut cb)).unwrap();
        assert_eq!(out, "Xin chào");
        assert_eq!(parts.len(), 2);
    }

    #[test]
    fn needs_key() {
        let e = Endpoint { adapter: Adapter::Anthropic, base_url: "http://127.0.0.1:9".into(), ..Default::default() };
        assert_eq!(list_models(&e).unwrap_err(), AiError::MissingKey);
    }
}
