use std::env;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/pipeline_cache/bridge.cpp");
    println!("cargo:rerun-if-changed=src/pipeline_cache/skia_headers/MANIFEST.sha256");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if target_arch == "wasm32" {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let headers = manifest_dir.join("src/pipeline_cache/skia_headers");

    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++20")
        .include(&headers)
        .file(manifest_dir.join("src/pipeline_cache/bridge.cpp"))
        .define("NDEBUG", None)
        .define("SK_RELEASE", None)
        .define("SK_GANESH", None)
        .warnings(false);

    match target_os.as_str() {
        "macos" => {
            build.define("SK_BUILD_FOR_MAC", None);
        }
        "ios" => {
            build.define("SK_BUILD_FOR_IOS", None);
        }
        "android" => {
            build.define("SK_BUILD_FOR_ANDROID", None);
        }
        "windows" => {
            build.define("SK_BUILD_FOR_WIN", None);
        }
        _ => {
            build.define("SK_BUILD_FOR_UNIX", None);
        }
    }

    build.compile("impasto_skia_persistent_cache");
}
