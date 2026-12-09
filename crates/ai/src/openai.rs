//! Adapter OpenAI-compatible: `/models`, `/chat/completions`, `/audio/transcriptions`.

use serde_json::{json, Value};

use crate::http::{agent, parse, read_json, read_sse, url, with_headers};
use crate::{AiError, ChatRequest, Endpoint, OnToken, Role};

fn auth(req: ureq::Request, ep: &Endpoint) -> ureq::Request {
    let req = with_headers(req, ep);
    match ep.api_key.as_deref().filter(|k| !k.is_empty()) {
        Some(k) => req.set("Authorization", &format!("Bearer {k}")),
        None => req,
    }
}

pub fn list_models(ep: &Endpoint) -> Result<Vec<String>, AiError> {
    let resp = auth(agent(ep).get(&url(&ep.base_url, "models")), ep).call()?;
    let v = read_json(resp)?;
    Ok(v["data"]
        .as_array()
        .map(|a| a.iter().filter_map(|m| m["id"].as_str().map(str::to_string)).collect())
        .unwrap_or_default())
}

pub(crate) fn messages(req: &ChatRequest) -> Vec<Value> {
    let mut out = Vec::new();
    if let Some(s) = req.system.as_deref().filter(|s| !s.is_empty()) {
        out.push(json!({"role": "system", "content": s}));
    }
    for m in &req.messages {
        let role = match m.role {
            Role::User => "user",
            Role::Assistant => "assistant",
        };
        out.push(json!({"role": role, "content": m.content}));
    }
    out
}

pub(crate) fn body(ep: &Endpoint, req: &ChatRequest, stream: bool) -> Value {
    let mut b = json!({"messages": messages(req), "stream": stream});
    if !ep.model.is_empty() {
        b["model"] = json!(ep.model);
    }
    if let Some(t) = req.temperature {
        b["temperature"] = json!(t);
    }
    if let Some(n) = req.max_tokens {
        b["max_tokens"] = json!(n);
    }
    if req.json {
        b["response_format"] = json!({"type": "json_object"});
    }
    b
}

/// Gửi tới `<path>` (chat/completions) và đọc kết quả, dùng chung cho OpenAI và Azure.
pub(crate) fn chat_at(
    ep: &Endpoint,
    full_url: &str,
    req: &ChatRequest,
    on_token: Option<OnToken<'_>>,
    authorize: impl Fn(ureq::Request) -> Result<ureq::Request, AiError>,
) -> Result<String, AiError> {
    let stream = on_token.is_some();
    let resp = authorize(agent(ep).post(full_url))?.send_json(body(ep, req, stream))?;
    match on_token {
        None => {
            let v = read_json(resp)?;
            v["choices"][0]["message"]["content"]
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| AiError::Parse(v.to_string().chars().take(200).collect()))
        }
        Some(cb) => {
            let mut out = String::new();
            read_sse(resp.into_reader(), |_, d| {
                let v = parse(d)?;
                if let Some(t) = v["choices"][0]["delta"]["content"].as_str() {
                    if !t.is_empty() {
                        cb(t);
                        out.push_str(t);
                    }
                }
                Ok(())
            })?;
            Ok(out)
        }
    }
}

pub fn chat(ep: &Endpoint, req: &ChatRequest, on_token: Option<OnToken<'_>>) -> Result<String, AiError> {
    chat_at(ep, &url(&ep.base_url, "chat/completions"), req, on_token, |r| Ok(auth(r, ep)))
}

/// WAV 16-bit mono từ mẫu f32.
pub(crate) fn wav_bytes(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut w = Vec::with_capacity(44 + data_len as usize);
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + data_len).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes()); // PCM
    w.extend_from_slice(&1u16.to_le_bytes()); // mono
    w.extend_from_slice(&sample_rate.to_le_bytes());
    w.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        w.extend_from_slice(&v.to_le_bytes());
    }
    w
}

pub fn transcribe(ep: &Endpoint, samples: &[f32], sample_rate: u32, lang: Option<&str>) -> Result<String, AiError> {
    let boundary = format!("switchsound{:016x}", rand_u64());
    let mut body = Vec::new();
    let mut field = |name: &str, value: &str| {
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes(),
        );
    };
    field("model", if ep.model.is_empty() { "whisper-1" } else { &ep.model });
    field("response_format", "json");
    if let Some(l) = lang.filter(|l| !l.is_empty() && *l != "auto") {
        field("language", l);
    }
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(&wav_bytes(samples, sample_rate));
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let req = auth(agent(ep).post(&url(&ep.base_url, "audio/transcriptions")), ep)
        .set("Content-Type", &format!("multipart/form-data; boundary={boundary}"));
    let v = read_json(req.send_bytes(&body)?)?;
    Ok(v["text"].as_str().unwrap_or_default().trim().to_string())
}

/// Tên ngôn ngữ cho câu lệnh nhận dạng (mã lạ thì giữ nguyên mã).
fn lang_name(code: &str) -> &str {
    match code {
        "vi" => "Vietnamese",
        "en" => "English",
        "zh" => "Chinese",
        "ja" => "Japanese",
        "ko" => "Korean",
        "fr" => "French",
        "de" => "German",
        "es" => "Spanish",
        "ru" => "Russian",
        "th" => "Thai",
        "id" => "Indonesian",
        other => other,
    }
}

/// Nhận dạng bằng model nghe được âm thanh qua `/chat/completions` (`input_audio`, WAV base64):
/// llama.cpp server với Gemma 3n / 4 (`--mmproj`), Qwen2.5-Omni…
pub fn transcribe_chat(ep: &Endpoint, samples: &[f32], sample_rate: u32, lang: Option<&str>) -> Result<String, AiError> {
    use base64::Engine as _;
    let lang = lang.filter(|l| !l.is_empty() && *l != "auto");
    let prompt = format!(
        "Transcribe the speech in this audio verbatim{}. Keep the original language, add punctuation and \
         capitalization. Output only the transcript, with no comments or translation. If there is no speech, \
         output nothing.",
        lang.map(|l| format!(" (the language is {})", lang_name(l))).unwrap_or_default()
    );
    let audio = base64::engine::general_purpose::STANDARD.encode(wav_bytes(samples, sample_rate));
    let mut b = json!({
        "messages": [{"role": "user", "content": [
            {"type": "text", "text": prompt},
            {"type": "input_audio", "input_audio": {"data": audio, "format": "wav"}},
        ]}],
        "temperature": 0,
        "stream": false,
    });
    if !ep.model.is_empty() {
        b["model"] = json!(ep.model);
    }
    let resp = auth(agent(ep).post(&url(&ep.base_url, "chat/completions")), ep).send_json(b)?;
    let v = read_json(resp)?;
    let text = v["choices"][0]["message"]["content"]
        .as_str()
        .ok_or_else(|| AiError::Parse(v.to_string().chars().take(200).collect()))?;
    // Model đôi khi bọc cả câu trong ngoặc kép.
    Ok(text.trim().trim_matches(|c| c == '"' || c == '“' || c == '”').trim().to_string())
}

pub(crate) fn rand_u64() -> u64 {
    let mut b = [0u8; 8];
    let _ = getrandom::getrandom(&mut b);
    u64::from_le_bytes(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::mock::serve;
    use crate::{Adapter, Message};

    fn ep(base: &str) -> Endpoint {
        Endpoint {
            adapter: Adapter::OpenAi,
            base_url: format!("{base}/v1"),
            api_key: Some("sk-test".into()),
            model: "m1".into(),
            ..Default::default()
        }
    }

    #[test]
    fn chat_non_stream() {
        let m = serve(200, "application/json", r#"{"choices":[{"message":{"content":"Xin chào"}}]}"#);
        let req = ChatRequest { system: Some("sys".into()), messages: vec![Message::user("hi")], ..Default::default() };
        assert_eq!(chat(&ep(&m.base), &req, None).unwrap(), "Xin chào");
        let r = m.request();
        assert!(r.starts_with("POST /v1/chat/completions"));
        assert!(r.contains("Authorization: Bearer sk-test"));
        assert!(r.contains(r#""role":"system""#) && r.contains(r#""model":"m1""#) && r.contains(r#""stream":false"#));
    }

    #[test]
    fn chat_stream() {
        let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\ndata: [DONE]\n\n";
        let m = serve(200, "text/event-stream", sse);
        let mut parts = Vec::new();
        let mut cb = |t: &str| parts.push(t.to_string());
        let out = chat(&ep(&m.base), &ChatRequest { messages: vec![Message::user("x")], ..Default::default() }, Some(&mut cb)).unwrap();
        assert_eq!(out, "Hello");
        assert_eq!(parts, vec!["Hel", "lo"]);
        assert!(m.request().contains(r#""stream":true"#));
    }

    #[test]
    fn models_and_errors() {
        let m = serve(200, "application/json", r#"{"data":[{"id":"b"},{"id":"a"}]}"#);
        assert_eq!(crate::list_models(&ep(&m.base)).unwrap(), vec!["a", "b"]);
        let m = serve(401, "application/json", r#"{"error":{"message":"bad key"}}"#);
        let e = list_models(&ep(&m.base)).unwrap_err();
        assert!(matches!(e, AiError::Http { status: 401, .. }));
        assert!(e.to_string().contains("bad key"));
    }

    #[test]
    fn transcribe_multipart() {
        let m = serve(200, "application/json", r#"{"text":" xin chào "}"#);
        let out = transcribe(&ep(&m.base), &[0.0, 0.5, -0.5], 16000, Some("vi")).unwrap();
        assert_eq!(out, "xin chào");
        let r = m.request();
        assert!(r.starts_with("POST /v1/audio/transcriptions"));
        assert!(r.contains("multipart/form-data; boundary="));
        assert!(r.contains("name=\"language\"\r\n\r\nvi") && r.contains("RIFF"));
    }

    #[test]
    fn transcribe_via_chat() {
        let m = serve(200, "application/json", r#"{"choices":[{"message":{"content":" \"Xin chào các bạn.\" "}}]}"#);
        let e = Endpoint { stt_chat: true, ..ep(&m.base) };
        let out = crate::transcribe(&e, &[0.0, 0.5, -0.5], 16000, Some("vi")).unwrap();
        assert_eq!(out, "Xin chào các bạn.");
        let r = m.request();
        assert!(r.starts_with("POST /v1/chat/completions"));
        assert!(r.contains(r#""type":"input_audio""#) && r.contains(r#""format":"wav""#));
        assert!(r.contains("Vietnamese"));
        // "UklGR" = "RIFF" sau base64: âm thanh gửi dạng WAV.
        assert!(r.contains(r#""data":"UklGR"#));
    }

    #[test]
    fn wav_header() {
        let w = wav_bytes(&[0.0; 10], 16000);
        assert_eq!(w.len(), 44 + 20);
        assert_eq!(&w[..4], b"RIFF");
        assert_eq!(&w[8..12], b"WAVE");
    }
}
