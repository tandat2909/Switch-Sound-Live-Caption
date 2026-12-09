//! Phát hiện GPU có thể chạy Whisper: Linux qua Vulkan (Intel, AMD, NVIDIA) — không cần CUDA;
//! macOS qua Metal.
#![cfg_attr(target_os = "macos", allow(dead_code, unused_imports))]

use std::path::Path;

#[cfg_attr(windows, allow(unused_imports))]
use switch_sound_core::i18n;

#[derive(Debug, Clone, PartialEq)]
pub struct GpuInfo {
    pub vendor: &'static str,
    pub driver: String,
    /// Có driver Vulkan dùng được cho card này.
    pub vulkan: bool,
    pub note: &'static str,
}

#[cfg(not(windows))]
fn icd_exists(prefix: &str) -> bool {
    ["/usr/share/vulkan/icd.d", "/etc/vulkan/icd.d", "/usr/local/share/vulkan/icd.d"].iter().any(|d| {
        std::fs::read_dir(d)
            .map(|r| r.flatten().any(|e| e.file_name().to_string_lossy().starts_with(prefix)))
            .unwrap_or(false)
    })
}

/// macOS: Whisper chạy GPU qua Metal (whisper-rs feature `metal`), máy Mac nào cũng có.
/// Trường `vulkan` ở đây nghĩa là "GPU dùng được cho Whisper".
#[cfg(target_os = "macos")]
pub fn detect() -> Vec<GpuInfo> {
    let vendor = if cfg!(target_arch = "aarch64") { "Apple" } else { "Mac" };
    vec![GpuInfo { vendor, driver: "Metal".into(), vulkan: true, note: "" }]
}

/// Windows: không đọc từng card; driver đồ hoạ của Intel / AMD / NVIDIA trên Windows đều kèm
/// Vulkan, nên có `vulkan-1.dll` (Vulkan loader) là coi như dùng được. whisper.cpp tự chọn card.
#[cfg(windows)]
pub fn detect() -> Vec<GpuInfo> {
    if !vulkan_loader() {
        return Vec::new();
    }
    vec![GpuInfo { vendor: "Vulkan", driver: "vulkan-1.dll".into(), vulkan: true, note: "" }]
}

#[cfg(windows)]
pub fn vulkan_loader() -> bool {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    Path::new(&root).join("System32").join("vulkan-1.dll").exists()
}

/// Các card đồ hoạ trong /sys/class/drm và khả năng chạy Vulkan.
#[cfg(not(any(target_os = "macos", windows)))]
pub fn detect() -> Vec<GpuInfo> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir("/sys/class/drm") else { return out };
    let mut cards: Vec<_> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let n = p.file_name().unwrap().to_string_lossy().into_owned();
            n.starts_with("card") && n[4..].chars().all(|c| c.is_ascii_digit())
        })
        .collect();
    cards.sort();
    for c in cards {
        let dev = c.join("device");
        let vendor = std::fs::read_to_string(dev.join("vendor")).unwrap_or_default();
        let driver = std::fs::read_link(dev.join("driver"))
            .ok()
            .and_then(|p| p.file_name().map(|f| f.to_string_lossy().into_owned()))
            .unwrap_or_default();
        let info = match (vendor.trim(), driver.as_str()) {
            ("0x8086", "i915" | "xe") => GpuInfo {
                vendor: "Intel",
                vulkan: icd_exists("intel"),
                driver,
                note: i18n::tr("GPU tích hợp: nhanh hơn CPU một chút với Whisper small"),
            },
            ("0x1002", "amdgpu") => GpuInfo { vendor: "AMD", vulkan: icd_exists("radeon"), driver, note: "" },
            ("0x1002", _) => GpuInfo { vendor: "AMD", vulkan: false, driver, note: i18n::tr("driver cũ, không có Vulkan") },
            ("0x10de", "nvidia") => GpuInfo { vendor: "NVIDIA", vulkan: icd_exists("nvidia"), driver, note: "" },
            ("0x10de", "nouveau") => GpuInfo {
                vendor: "NVIDIA",
                vulkan: false,
                driver,
                note: i18n::tr("driver nouveau: cài driver NVIDIA chính hãng để dùng GPU"),
            },
            ("0x10de", _) => GpuInfo { vendor: "NVIDIA", vulkan: false, driver, note: i18n::tr("chưa có driver") },
            _ => continue,
        };
        out.push(info);
    }
    out
}

/// Máy có thư viện Vulkan (loader) không. macOS: Metal luôn có sẵn.
#[cfg(target_os = "macos")]
pub fn vulkan_loader() -> bool {
    true
}

/// Máy có thư viện Vulkan (loader) không.
#[cfg(not(any(target_os = "macos", windows)))]
pub fn vulkan_loader() -> bool {
    ["/usr/lib/x86_64-linux-gnu/libvulkan.so.1", "/usr/lib/libvulkan.so.1", "/usr/lib64/libvulkan.so.1"]
        .iter()
        .any(|p| Path::new(p).exists())
}

/// Có driver NVIDIA (thư viện CUDA driver API) để chạy bản Whisper CUDA không.
#[cfg(windows)]
pub fn nvidia_driver() -> bool {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    Path::new(&root).join("System32").join("nvcuda.dll").exists()
}

/// Có driver NVIDIA (thư viện CUDA driver API) để chạy bản Whisper CUDA không.
#[cfg(not(any(target_os = "macos", windows)))]
pub fn nvidia_driver() -> bool {
    ["/usr/lib/x86_64-linux-gnu/libcuda.so.1", "/usr/lib/libcuda.so.1", "/usr/lib64/libcuda.so.1"]
        .iter()
        .any(|p| Path::new(p).exists())
}

/// macOS không có CUDA.
#[cfg(target_os = "macos")]
pub fn nvidia_driver() -> bool {
    false
}

pub fn any_vulkan_gpu() -> bool {
    vulkan_loader() && detect().iter().any(|g| g.vulkan)
}
