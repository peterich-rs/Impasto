use std::env;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let target_vendor = env::var("CARGO_CFG_TARGET_VENDOR").unwrap_or_default();
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_default());

    if env::var_os("CARGO_FEATURE_HOST").is_some() {
        let signpost = manifest_dir.join("src/host/diagnostics/signpost.c");
        println!("cargo:rerun-if-changed={}", signpost.display());
        if target_vendor == "apple" {
            cc::Build::new().file(&signpost).compile("impasto_signpost");
        }
    }

    if env::var_os("CARGO_FEATURE_RASTER").is_some() {
        let bridge = manifest_dir.join("src/raster/pipeline_cache/bridge.cpp");
        let manifest = manifest_dir.join("src/raster/pipeline_cache/skia_headers/MANIFEST.sha256");
        println!("cargo:rerun-if-changed={}", bridge.display());
        println!("cargo:rerun-if-changed={}", manifest.display());
        if matches!(target_os.as_str(), "macos" | "ios" | "android") || target_env == "ohos" {
            let headers = manifest_dir.join("src/raster/pipeline_cache/skia_headers");
            let mut build = cc::Build::new();
            build
                .cpp(true)
                .std("c++20")
                .include(&headers)
                .file(&bridge)
                .define("NDEBUG", None)
                .define("SK_RELEASE", None)
                .define("SK_GANESH", None)
                .warnings(false);
            if target_env == "ohos" {
                build.define("SK_BUILD_FOR_UNIX", None);
            } else {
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
                    _ => unreachable!(),
                }
            }
            build.compile("impasto_skia_persistent_cache");
        }

        if target_os == "android" || target_env == "ohos" {
            let graphite_bridge = manifest_dir.join("src/raster/vulkan/graphite_bridge.cpp");
            println!("cargo:rerun-if-changed={}", graphite_bridge.display());
            let headers = manifest_dir.join("src/raster/pipeline_cache/skia_headers");
            let mut build = cc::Build::new();
            build
                .cpp(true)
                .std("c++20")
                .include(&headers)
                .file(&graphite_bridge)
                .define("NDEBUG", None)
                .define("SK_RELEASE", None)
                .define("SK_GRAPHITE", None)
                .define("SK_VULKAN", None)
                .warnings(false);
            if target_env == "ohos" {
                build.define("SK_BUILD_FOR_UNIX", None);
            } else {
                build.define("SK_BUILD_FOR_ANDROID", None);
            }
            build.compile("impasto_skia_graphite_vulkan");
        }
    }
}
