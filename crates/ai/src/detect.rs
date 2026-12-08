//! Tự phát hiện server AI chạy trên máy (Ollama, LM Studio, llama.cpp…): gọi nhanh `/v1/models`.

use std::time::Duration;

use crate::{catalog, list_models, Endpoint};

/// Một server local tìm thấy.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub provider_id: &'static str,
    pub base_url: String,
    pub models: Vec<String>,
}

/// Thử từng nhà cung cấp local trong danh mục (timeout ngắn). Chạy ở luồng nền.
pub fn local_servers() -> Vec<Found> {
    catalog()
        .into_iter()
        .filter(|p| p.caps.local)
        .filter_map(|p| {
            let ep = Endpoint { adapter: p.adapter, base_url: p.base_url.to_string(), timeout_secs: 2, ..Default::default() };
            if !reachable(&ep.base_url) {
                return None;
            }
            let models = list_models(&ep).ok()?;
            Some(Found { provider_id: p.id, base_url: ep.base_url, models })
        })
        .collect()
}

/// Cổng có đang mở không (tránh chờ timeout HTTP khi không có gì lắng nghe).
fn reachable(base_url: &str) -> bool {
    let host_port = base_url.split("://").nth(1).and_then(|r| r.split('/').next()).unwrap_or_default();
    let Ok(mut addrs) = std::net::ToSocketAddrs::to_socket_addrs(&host_port) else { return false };
    addrs.any(|a| std::net::TcpStream::connect_timeout(&a, Duration::from_millis(300)).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_port_is_unreachable() {
        // Cổng 9 (discard) hầu như không mở trên máy dev/CI.
        assert!(!reachable("http://127.0.0.1:9/v1"));
        assert!(!reachable("not a url"));
    }
}
