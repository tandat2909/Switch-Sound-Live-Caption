//! macOS: whisper.cpp (ggml-metal, Objective-C) dùng `@available(...)`, clang biên dịch thành lời gọi
//! `___isPlatformVersionAtLeast` nằm trong thư viện runtime của clang (`libclang_rt.osx.a`).
//! rustc liên kết với `-nodefaultlibs` nên thư viện đó không tự được thêm vào: thêm ở đây.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let out = std::process::Command::new("clang").arg("--print-file-name=libclang_rt.osx.a").output();
    let path = out.ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    // Không tìm thấy thì clang chỉ in lại tên file (đường dẫn tương đối).
    if std::path::Path::new(&path).is_absolute() && std::path::Path::new(&path).exists() {
        println!("cargo:rustc-link-arg={path}");
    } else {
        println!("cargo:warning=không tìm thấy libclang_rt.osx.a (clang --print-file-name), liên kết Metal có thể lỗi");
    }
}
