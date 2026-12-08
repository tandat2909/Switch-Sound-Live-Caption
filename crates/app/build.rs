fn main() {
    // Tiếng Việt là ngôn ngữ gốc trong @tr(...); bản dịch tiếng Anh ở lang/en/LC_MESSAGES/switch-sound-app.po
    // được đóng gói vào app (đổi ngôn ngữ lúc chạy bằng slint::select_bundled_translation).
    let config = slint_build::CompilerConfiguration::new()
        .with_bundled_translations("lang")
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    slint_build::compile_with_config("ui/app.slint", config).expect("biên dịch giao diện Slint");
}
