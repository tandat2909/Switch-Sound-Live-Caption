//! Kết nối một chạm với OpenRouter (OAuth PKCE): mở trình duyệt, người dùng đồng ý,
//! OpenRouter chuyển về `http://localhost:<cổng>/callback?code=…`, app đổi `code` lấy API key.
//!
//! Các hãng khác (OpenAI, Anthropic, Gemini…) không có OAuth cho app bên thứ ba: dùng API key.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use sha2::{Digest, Sha256};

use crate::AiError;

const AUTH_URL: &str = "https://openrouter.ai/auth";
const KEY_URL: &str = "https://openrouter.ai/api/v1/auth/keys";

/// Phiên đăng nhập đang chờ trình duyệt quay về.
pub struct PkceLogin {
    listener: TcpListener,
    verifier: String,
    /// Địa chỉ cần mở trong trình duyệt.
    pub url: String,
}

fn random_verifier() -> String {
    let mut b = [0u8; 48];
    let _ = getrandom::getrandom(&mut b);
    URL_SAFE_NO_PAD.encode(b)
}

pub fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// Bắt đầu: mở cổng lắng nghe trên localhost và tạo URL đăng nhập.
pub fn start() -> Result<PkceLogin, AiError> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let verifier = random_verifier();
    let url = format!(
        "{AUTH_URL}?callback_url=http://localhost:{port}/callback&code_challenge={}&code_challenge_method=S256",
        challenge(&verifier)
    );
    Ok(PkceLogin { listener, verifier, url })
}

/// Lấy `code` từ dòng yêu cầu HTTP: "GET /callback?code=abc&x=y HTTP/1.1".
fn code_from_request_line(line: &str) -> Option<String> {
    let path = line.split_whitespace().nth(1)?;
    let query = path.split_once('?')?.1;
    query
        .split('&')
        .find_map(|kv| kv.strip_prefix("code="))
        .filter(|c| !c.is_empty())
        .map(str::to_string)
}

impl PkceLogin {
    /// Chờ trình duyệt quay về (tối đa `timeout`), rồi đổi `code` lấy API key.
    pub fn finish(self, timeout: Duration) -> Result<String, AiError> {
        let code = self.wait_code(timeout)?;
        let resp = ureq::post(KEY_URL).send_json(serde_json::json!({
            "code": code,
            "code_verifier": self.verifier,
            "code_challenge_method": "S256",
        }))?;
        let v: serde_json::Value = serde_json::from_str(&resp.into_string()?).map_err(|e| AiError::Parse(e.to_string()))?;
        v["key"].as_str().map(str::to_string).ok_or_else(|| AiError::Parse(v.to_string()))
    }

    fn wait_code(&self, timeout: Duration) -> Result<String, AiError> {
        self.listener.set_nonblocking(true)?;
        let deadline = Instant::now() + timeout;
        loop {
            match self.listener.accept() {
                Ok((mut s, _)) => {
                    s.set_nonblocking(false)?;
                    s.set_read_timeout(Some(Duration::from_secs(5)))?;
                    let mut line = String::new();
                    BufReader::new(&s).read_line(&mut line)?;
                    let code = code_from_request_line(&line);
                    let page = if code.is_some() {
                        "Switch Sound: đã kết nối OpenRouter. Bạn có thể đóng tab này. / Connected, you can close this tab."
                    } else {
                        "Switch Sound: không nhận được mã đăng nhập. / No authorization code received."
                    };
                    let _ = write!(
                        s,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
                        page.len()
                    );
                    if let Some(c) = code {
                        return Ok(c);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if Instant::now() >= deadline {
                        return Err(AiError::Cancelled);
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_challenge_rfc7636_example() {
        // Ví dụ trong RFC 7636, phụ lục B.
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn parse_code() {
        assert_eq!(code_from_request_line("GET /callback?code=abc123&x=1 HTTP/1.1"), Some("abc123".into()));
        assert_eq!(code_from_request_line("GET /callback HTTP/1.1"), None);
        assert_eq!(code_from_request_line("GET /callback?code= HTTP/1.1"), None);
    }

    #[test]
    fn callback_round_trip() {
        let login = start().unwrap();
        let port = login.listener.local_addr().unwrap().port();
        assert!(login.url.contains(&format!("callback_url=http://localhost:{port}/callback")));
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            let _ = write!(s, "GET /callback?code=xyz HTTP/1.1\r\nHost: localhost\r\n\r\n");
            let mut r = String::new();
            let _ = std::io::Read::read_to_string(&mut s, &mut r);
        });
        assert_eq!(login.wait_code(Duration::from_secs(5)).unwrap(), "xyz");
    }

    #[test]
    fn verifier_length_ok() {
        let v = random_verifier();
        assert!((43..=128).contains(&v.len()));
    }
}
