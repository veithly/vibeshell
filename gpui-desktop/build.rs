fn main() {
    #[cfg(target_os = "macos")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let source = "src/documents/preview/movie/player.m";
        println!("cargo:rerun-if-changed={source}");
        let mut build = cc::Build::new();
        if cfg!(feature = "ui-tests") {
            build.define("VS_TEST_AUDIO", None);
        }
        build.file(source).flag("-fobjc-arc").compile("vs_movie");
        for framework in [
            "AVFoundation",
            "Accelerate",
            "CoreMedia",
            "CoreVideo",
            "Foundation",
            "MediaToolbox",
        ] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
}
