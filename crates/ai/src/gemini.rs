//! Adapter Google Gemini API: `GET /models`, `POST /models/{m}:generateContent`
//! và `:streamGenerateContent?alt=sse`. Key gửi qua header `x-goog-api-key`.

use serde_json::{json, Value};

use crate::http::{agent, parse, read_json, read_sse, url, with_headers};
use crate::{AiError, ChatRequest, Endpoint, OnToken, Role};

fn auth(req: ureq::Request, ep: &Endpoint) -> Result<ureq::Request, AiError> {
    let key = ep.api_key.as_deref().filter(|k| !k.is_empty()).ok_or(AiError::MissingKey)?;
    Ok(with_headers(req, ep).set("x-goog-api-key", key))
}

/// "models/gemini-2.5-flash" -> "gemini-2.5-flash"
fn short(name: &str) -> &str {
    name.strip_prefix("models/").unwrap_or(name)
}

pub fn list_models(ep: &Endpoint) -> Result<Vec<String>, AiError> {
    let resp = auth(agent(ep).get(&url(&ep.base_url, "models?pageSize=200")), ep)?.call()?;
    let v = read_json(resp)?;
    Ok(v["models"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|m| {
                    m["supportedGenerationMethods"]
                        .as_array()
                        .is_none_or(|g| g.iter().any(|x| x.as_str() == Some("generateContent")))
                })
                .filter_map(|m| m["name"].as_str().map(|n| short(n).to_string()))
                .collect()
        })
        .unwrap_or_default())
}

fn body(req: &ChatRequest) -> Value {
    let contents: Vec<Value> = req
        .messages
        .iter()
        .map(|m| {
            let role = match m.role {
                Role::User => "user",
                Role::Assistant => "model",
            };
            json!({"role": role, "parts": [{"text": m.content}]})
        })
        .collect();
    let mut b = json!({"contents": contents});
    if let Some(s) = req.system.as_deref().filter(|s| !s.is_empty()) {
        b["systemInstruction"] = json!({"parts": [{"text": s}]});
    }
    let mut gen = serde_json::Map::new();
    if let Some(t) = req.temperature {
        gen.insert("temperature".into(), json!(t));
    }
    if let Some(n) = req.max_tokens {
        gen.insert("maxOutputTokens".into(), json!(n));
    }
    if req.json {
        gen.insert("responseMimeType".into(), json!("application/json"));
    }
    if !gen.is_empty() {
        b["generationConfig"] = Value::Object(gen);
    }
    b
}

fn text_of(v: &Value) -> String {
    v["candidates"][0]["content"]["parts"]
        .as_array()
        .map(|p| p.iter().filter_map(|x| x["text"].as_str()).collect())
        .unwrap_or_default()
}

pub fn chat(ep: &Endpoint, req: &ChatRequest, on_token: Option<OnToken<'_>>) -> Result<String, AiError> {
    let model = short(&ep.model);
    match on_token {
        None => {
            let u = url(&ep.base_url, &format!("models/{model}:generateContent"));
            let v = read_json(auth(agent(ep).post(&u), ep)?.send_json(body(req))?)?;
            Ok(text_of(&v))
        }
        Some(cb) => {
            let u = url(&ep.base_url, &format!("models/{model}:streamGenerateContent?alt=sse"));
            let resp = auth(agent(ep).post(&u), ep)?.send_json(body(req))?;
            let mut out = String::new();
            read_sse(resp.into_reader(), |_, d| {
                let t = text_of(&parse(d)?);
                if !t.is_empty() {
                    cb(&t);
                    out.push_str(&t);
                }
                Ok(())
            })?;
            Ok(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::mock::serve;
    use crate::{Adapter, Message};

    fn ep(base: &str) -> Endpoint {
        Endpoint {
            adapter: Adapter::Gemini,
            base_url: format!("{base}/v1beta"),
            api_key: Some("gk".into()),
            model: "models/gemini-2.5-flash".into(),
            ..Default::default()
        }
    }

    #[test]
    fn generate_with_system_and_json() {
        let m = serve(200, "application/json", r#"{"candidates":[{"content":{"parts":[{"text":"{\"a\":1}"}]}}]}"#);
        let req = ChatRequest { system: Some("S".into()), messages: vec![Message::user("hi")], json: true, ..Default::default() };
        assert_eq!(chat(&ep(&m.base), &req, None).unwrap(), r#"{"a":1}"#);
        let r = m.request();
        assert!(r.starts_with("POST /v1beta/models/gemini-2.5-flash:generateContent"));
        assert!(r.contains("x-goog-api-key: gk"));
        assert!(r.contains("systemInstruction") && r.contains("application/json"));
    }

    #[test]
    fn stream_sse() {
        let sse = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Một\"}]}}]}\r\n\r\ndata: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\" hai\"}]}}]}\r\n\r\n";
        let m = serve(200, "text/event-stream", sse);
        let mut cb = |_: &str| {};
        let out = chat(&ep(&m.base), &ChatRequest { messages: vec![Message::user("x")], ..Default::default() }, Some(&mut cb)).unwrap();
        assert_eq!(out, "Một hai");
        assert!(m.request().contains(":streamGenerateContent?alt=sse"));
    }

    #[test]
    fn models_filtered() {
        let m = serve(
            200,
            "application/json",
            r#"{"models":[{"name":"models/gemini-2.5-flash","supportedGenerationMethods":["generateContent"]},{"name":"models/embedding-001","supportedGenerationMethods":["embedContent"]}]}"#,
        );
        assert_eq!(list_models(&ep(&m.base)).unwrap(), vec!["gemini-2.5-flash"]);
    }
}
