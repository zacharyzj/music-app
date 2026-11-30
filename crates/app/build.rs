fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        println!("cargo:rerun-if-changed=src/android/font_match.c");
        cc::Build::new()
            .file("src/android/font_match.c")
            .define("__ANDROID_UNAVAILABLE_SYMBOLS_ARE_WEAK__", None)
            .compile("android_font_match");
        let config = slint_build::CompilerConfiguration::new()
            .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles);
        slint_build::compile_with_config("ui/android.slint", config).unwrap();
    } else {
        slint_build::compile("ui/app.slint").unwrap();
    }
}
