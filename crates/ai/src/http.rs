//! Phần HTTP dùng chung: agent có timeout, header, đọc SSE.

use std::io::{BufRead, BufReader, Read};
use std::time::Duration;

use crate::{AiError, Endpoint};

pub fn agent(ep: &Endpoint) -> ureq::Agent {
    let secs = if ep.timeout_secs == 0 { 120 } else { ep.timeout_secs };
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(secs))
        .user_agent(concat!("switch-sound/", env!("CARGO_PKG_VERSION")))
        .build()
}

/// Ghép `base_url` với đường dẫn (bỏ dấu `/` thừa).
pub fn url(base: &str, path: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), path.trim_start_matches('/'))
}

pub fn with_headers(mut req: ureq::Request, ep: &Endpoint) -> ureq::Request {
    for (k, v) in &ep.extra_headers {
        req = req.set(k, v);
    }
    req
}

pub fn read_json(resp: ureq::Response) -> Result<serde_json::Value, AiError> {
    let body = resp.into_string()?;
    serde_json::from_str(&body).map_err(|e| AiError::Parse(format!("{e}: {}", body.chars().take(200).collect::<String>())))
}

/// Đọc luồng Server-Sent Events: gọi `on_data` cho mỗi dòng `data:` (đã bỏ tiền tố);
/// dừng khi gặp `[DONE]` hoặc hết luồng. `on_event` nhận tên sự kiện (`event:`) nếu có.
pub fn read_sse(
    reader: impl Read,
    mut on_data: impl FnMut(Option<&str>, &str) -> Result<(), AiError>,
) -> Result<(), AiError> {
    let mut event: Option<String> = None;
    for line in BufReader::new(reader).lines() {
        let line = line?;
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            event = None;
            continue;
        }
        if let Some(e) = line.strip_prefix("event:") {
            event = Some(e.trim().to_string());
        } else if let Some(d) = line.strip_prefix("data:") {
            let d = d.trim_start();
            if d == "[DONE]" {
                break;
            }
            on_data(event.as_deref(), d)?;
        }
    }
    Ok(())
}

pub fn parse(d: &str) -> Result<serde_json::Value, AiError> {
    serde_json::from_str(d).map_err(|e| AiError::Parse(e.to_string()))
}

#[cfg(test)]
pub mod mock {
    //! Máy chủ HTTP giả cho test: trả đúng một phản hồi định sẵn, ghi lại yêu cầu nhận được.
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;

    pub struct Mock {
        pub base: String,
        rx: mpsc::Receiver<String>,
    }

    impl Mock {
        /// Yêu cầu HTTP thô (dòng đầu + header + body) mà máy chủ giả đã nhận.
        pub fn request(&self) -> String {
            self.rx.recv_timeout(std::time::Duration::from_secs(5)).expect("không nhận được yêu cầu")
        }
    }

    /// Trả lần lượt các phản hồi JSON `(mã, body)`, mỗi yêu cầu một phản hồi.
    pub fn serve_seq(replies: Vec<(u16, String)>) -> Mock {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for (status, body) in replies {
                let Ok((mut s, _)) = listener.accept() else { return };
                let _ = tx.send(read_request(&mut s));
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes());
            }
        });
        Mock { base, rx }
    }

    fn read_request(s: &mut std::net::TcpStream) -> String {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = s.read(&mut chunk).unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            let text = String::from_utf8_lossy(&buf);
            if let Some(h) = text.find("\r\n\r\n") {
                let len = text[..h]
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().ok()).flatten()
                    })
                    .unwrap_or(0);
                if buf.len() >= h + 4 + len {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    /// `content_type`: VD "application/json" hoặc "text/event-stream".
    pub fn serve(status: u16, content_type: &str, body: &str) -> Mock {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (tx, rx) = mpsc::channel();
        let resp = format!(
            "HTTP/1.1 {status} X\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        std::thread::spawn(move || {
            let Ok((mut s, _)) = listener.accept() else { return };
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            // Đọc header, rồi đọc body theo Content-Length.
            loop {
                let n = s.read(&mut chunk).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buf);
                if let Some(h) = text.find("\r\n\r\n") {
                    let len = text[..h]
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().ok()).flatten()
                        })
                        .unwrap_or(0);
                    if buf.len() >= h + 4 + len {
                        break;
                    }
                }
            }
            let _ = tx.send(String::from_utf8_lossy(&buf).into_owned());
            let _ = s.write_all(resp.as_bytes());
        });
        Mock { base, rx }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_lines_events_and_done() {
        let raw = "event: a\ndata: {\"x\":1}\n\n: comment\ndata: {\"x\":2}\r\n\ndata: [DONE]\ndata: {\"x\":3}\n";
        let mut got = Vec::new();
        read_sse(raw.as_bytes(), |ev, d| {
            got.push((ev.map(str::to_string), d.to_string()));
            Ok(())
        })
        .unwrap();
        assert_eq!(got, vec![(Some("a".into()), "{\"x\":1}".into()), (None, "{\"x\":2}".into())]);
    }

    #[test]
    fn url_join() {
        assert_eq!(url("http://a/v1/", "/models"), "http://a/v1/models");
        assert_eq!(url("http://a/v1", "chat/completions"), "http://a/v1/chat/completions");
    }
}
