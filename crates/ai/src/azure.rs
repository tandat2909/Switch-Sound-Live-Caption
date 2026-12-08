//! Adapter Azure OpenAI: `{endpoint}/openai/deployments/{deployment}/chat/completions?api-version=…`,
//! xác thực bằng header `api-key`. "Model" ở đây là tên deployment.

use crate::http::{url, with_headers};
use crate::{openai, AiError, ChatRequest, Endpoint, OnToken};

const DEFAULT_VERSION: &str = "2024-10-21";

fn auth(req: ureq::Request, ep: &Endpoint) -> Result<ureq::Request, AiError> {
    let key = ep.api_key.as_deref().filter(|k| !k.is_empty()).ok_or(AiError::MissingKey)?;
    Ok(with_headers(req, ep).set("api-key", key))
}

fn version(ep: &Endpoint) -> &str {
    ep.api_version.as_deref().filter(|v| !v.is_empty()).unwrap_or(DEFAULT_VERSION)
}

fn require_key(ep: &Endpoint) -> Result<(), AiError> {
    ep.api_key.as_deref().filter(|k| !k.is_empty()).map(|_| ()).ok_or(AiError::MissingKey)
}

pub fn list_models(ep: &Endpoint) -> Result<Vec<String>, AiError> {
    // Liệt kê deployment cần quyền quản lý (ARM), không dùng được bằng api-key: trả về deployment đã nhập.
    require_key(ep)?;
    Ok(if ep.model.is_empty() { Vec::new() } else { vec![ep.model.clone()] })
}

pub fn chat(ep: &Endpoint, req: &ChatRequest, on_token: Option<OnToken<'_>>) -> Result<String, AiError> {
    if ep.model.is_empty() {
        return Err(AiError::Parse("thiếu tên deployment".into()));
    }
    require_key(ep)?;
    let full = format!(
        "{}?api-version={}",
        url(&ep.base_url, &format!("openai/deployments/{}/chat/completions", ep.model)),
        version(ep)
    );
    // Azure lấy model theo deployment trong URL: không gửi trường "model".
    let mut ep2 = ep.clone();
    ep2.model.clear();
    openai::chat_at(&ep2, &full, req, on_token, |r| auth(r, ep))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::mock::serve;
    use crate::{Adapter, Message};

    #[test]
    fn deployment_url_and_key_header() {
        let m = serve(200, "application/json", r#"{"choices":[{"message":{"content":"ok"}}]}"#);
        let ep = Endpoint {
            adapter: Adapter::Azure,
            base_url: m.base.clone(),
            api_key: Some("az".into()),
            model: "gpt4o-dep".into(),
            ..Default::default()
        };
        let out = chat(&ep, &ChatRequest { messages: vec![Message::user("x")], ..Default::default() }, None).unwrap();
        assert_eq!(out, "ok");
        let r = m.request();
        assert!(r.starts_with("POST /openai/deployments/gpt4o-dep/chat/completions?api-version=2024-10-21"));
        assert!(r.contains("api-key: az"));
        assert!(!r.contains("\"model\""));
    }

    #[test]
    fn missing_key() {
        let ep = Endpoint { adapter: Adapter::Azure, model: "d".into(), ..Default::default() };
        assert_eq!(list_models(&ep).unwrap_err(), AiError::MissingKey);
    }
}
