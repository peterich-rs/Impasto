use std::env;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo::rustc-check-cfg=cfg(impasto_metadata)");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/lib.rs");
    println!("cargo:rerun-if-changed=cc/mmkv_bridge.hpp");
    println!("cargo:rerun-if-changed=cc/mmkv_bridge.cc");

    for var in [
        "IPHONEOS_DEPLOYMENT_TARGET",
        "IPHONESIMULATOR_DEPLOYMENT_TARGET",
        "MACOSX_DEPLOYMENT_TARGET",
        "ANDROID_NDK_HOME",
        "ANDROID_NDK_ROOT",
        "NDK_HOME",
        "OHOS_NDK_HOME",
        "DEVECO_SDK_HOME",
        "CARGO_NDK_SYSROOT_PATH",
        "CLANG_PATH",
        "CXXSTDLIB",
    ] {
        println!("cargo:rerun-if-env-changed={var}");
    }

    let target = env::var("TARGET").unwrap_or_else(|_| panic!("mmkv-sys: TARGET is not set"));
    println!("cargo:rerun-if-env-changed=CXX_{target}");
    println!(
        "cargo:rerun-if-env-changed=CXX_{}",
        target.replace('-', "_")
    );

    if env::var_os("CARGO_CFG_IMPASTO_METADATA").is_some() {
        return;
    }

    let manifest_dir = PathBuf::from(
        env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| panic!("mmkv-sys: missing manifest dir")),
    );
    let mmkv_dir = manifest_dir.join("mmkv");
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();

    // Static archives are single-pass: the bridge must precede the core it
    // calls, and the core must precede the ARM AES objects it calls.
    compile_cxx_bridge(&manifest_dir, &mmkv_dir, &target, &target_os);
    compile_mmkv_core(&mmkv_dir, &target, &target_os);
    if target_arch == "aarch64" {
        compile_aes_arm64_asm(&mmkv_dir, &target, &target_os);
    }
    link_cxx_runtime(&target, &target_os, &target_env);
}

fn compile_mmkv_core(mmkv_dir: &Path, target: &str, target_os: &str) {
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++20")
        .cpp_link_stdlib(None)
        .warnings(false)
        .include(mmkv_dir)
        .define("FORCE_POSIX", None)
        .define("MMKV_EMBED_ZLIB", Some("1"));
    apply_size_and_platform_flags(&mut build, target, target_os);

    let mut sources = vec![
        "MMKV.cpp",
        "MMKV_IO.cpp",
        "MMKVLog.cpp",
        "CodedInputData.cpp",
        "CodedInputDataCrypt.cpp",
        "CodedOutputData.cpp",
        "KeyValueHolder.cpp",
        "PBUtility.cpp",
        "MiniPBCoder.cpp",
        "MMBuffer.cpp",
        "InterProcessLock.cpp",
        "MemoryFile.cpp",
        "ThreadLock.cpp",
        "aes/AESCrypt.cpp",
        "aes/openssl/openssl_aes_core.cpp",
        "aes/openssl/openssl_cfb128.cpp",
        "aes/openssl/openssl_md5_dgst.cpp",
        "aes/openssl/openssl_md5_one.cpp",
        "crc32/crc32_armv8.cpp",
        "crc32/zlib/crc32.cpp",
    ];
    if target_os == "linux" {
        sources.push("MemoryFile_Linux.cpp");
    }

    for source in sources {
        let path = mmkv_dir.join(source);
        println!("cargo:rerun-if-changed={}", path.display());
        build.file(path);
    }
    build.compile("mmkv_core");
}

fn compile_aes_arm64_asm(mmkv_dir: &Path, target: &str, target_os: &str) {
    let asm = mmkv_dir.join("aes/openssl/openssl_aesv8-armx.S");
    println!("cargo:rerun-if-changed={}", asm.display());

    let mut build = cc::Build::new();
    build
        .cpp(false)
        .warnings(false)
        .include(mmkv_dir)
        .define("FORCE_POSIX", None)
        .flag("-x")
        .flag("assembler-with-cpp");
    if matches!(target_os, "android" | "linux") {
        build.flag("-march=armv8-a+crypto");
    }
    apply_apple_min_version(&mut build, target, target_os);
    build.file(asm).compile("mmkv_aes_arm");
}

fn compile_cxx_bridge(manifest_dir: &Path, mmkv_dir: &Path, target: &str, target_os: &str) {
    let mut build = cxx_build::bridge("src/lib.rs");
    build
        .std("c++20")
        .cpp_link_stdlib(None)
        .include(mmkv_dir)
        .include(manifest_dir.join("cc"))
        .define("FORCE_POSIX", None)
        .define("MMKV_EMBED_ZLIB", Some("1"));
    apply_size_and_platform_flags(&mut build, target, target_os);
    build.flag_if_supported("-Wno-unused-parameter");
    build.file("cc/mmkv_bridge.cc").compile("mmkv_bridge");
}

fn apply_size_and_platform_flags(build: &mut cc::Build, target: &str, target_os: &str) {
    build
        .flag_if_supported("-Os")
        .flag_if_supported("-ffunction-sections")
        .flag_if_supported("-fdata-sections");
    apply_apple_min_version(build, target, target_os);
}

fn apply_apple_min_version(build: &mut cc::Build, target: &str, target_os: &str) {
    match target_os {
        "ios" => {
            if is_ios_simulator(target) {
                let min = env::var("IPHONESIMULATOR_DEPLOYMENT_TARGET")
                    .or_else(|_| env::var("IPHONEOS_DEPLOYMENT_TARGET"))
                    .unwrap_or_else(|_| "15.0".to_owned());
                build.flag(format!("-mios-simulator-version-min={min}"));
            } else {
                let min =
                    env::var("IPHONEOS_DEPLOYMENT_TARGET").unwrap_or_else(|_| "15.0".to_owned());
                build.flag(format!("-miphoneos-version-min={min}"));
            }
        }
        "macos" => {
            let min = env::var("MACOSX_DEPLOYMENT_TARGET").unwrap_or_else(|_| "13.0".to_owned());
            build.flag(format!("-mmacosx-version-min={min}"));
        }
        _ => {}
    }
}

fn is_ios_simulator(target: &str) -> bool {
    env::var("CARGO_CFG_TARGET_ABI").as_deref() == Ok("sim")
        || target.contains("ios-sim")
        || target.starts_with("x86_64-apple-ios")
}

fn link_cxx_runtime(target: &str, target_os: &str, target_env: &str) {
    if target_env == "ohos" {
        if let Some(lib_dir) = ohos_cxx_runtime_lib_dir(target) {
            let isolated = isolate_cxx_libs(&lib_dir, "ohos-cxx-runtime");
            println!("cargo:rustc-link-search=native={}", isolated.display());
            println!("cargo:rustc-link-lib=static=c++_static");
            println!("cargo:rustc-link-lib=static=c++abi");
            return;
        }
        panic!(
            "mmkv-sys: unable to locate OHOS NDK C++ runtime libraries (libc++_static.a) for {target}"
        );
    }
    match target_os {
        "android" => {
            let Some(lib_dir) = android_cxx_runtime_lib_dir(target) else {
                panic!(
                    "mmkv-sys: unable to locate Android NDK C++ runtime libraries (libc++_static.a) for {target}"
                );
            };
            let isolated = isolate_cxx_libs(&lib_dir, "android-cxx-runtime");
            println!("cargo:rustc-link-search=native={}", isolated.display());
            println!("cargo:rustc-link-lib=static=c++_static");
            println!("cargo:rustc-link-lib=static=c++abi");
        }
        "macos" | "ios" => {
            println!("cargo:rustc-link-lib=c++");
        }
        "linux" => {
            let stdlib = env::var("CXXSTDLIB").unwrap_or_else(|_| "stdc++".to_owned());
            if !stdlib.is_empty() {
                println!("cargo:rustc-link-lib={stdlib}");
            }
        }
        _ => {}
    }
}

fn ohos_cxx_runtime_lib_dir(target: &str) -> Option<PathBuf> {
    let ohos_triple = if target.starts_with("aarch64-") {
        "aarch64-linux-ohos"
    } else if target.starts_with("x86_64-") {
        "x86_64-linux-ohos"
    } else if target.starts_with("armv7-") {
        "arm-linux-ohos"
    } else {
        return None;
    };
    for env_name in [
        format!("CXX_{target}"),
        format!("CXX_{}", target.replace('-', "_")),
    ] {
        if let Ok(cxx) = env::var(&env_name)
            && let Some(llvm_root) = PathBuf::from(cxx).parent().and_then(Path::parent)
        {
            let lib_dir = llvm_root.join("lib").join(ohos_triple);
            if has_static_libcxx(&lib_dir) {
                return Some(lib_dir);
            }
        }
    }
    for env_name in ["OHOS_NDK_HOME", "DEVECO_SDK_HOME"] {
        if let Ok(root) = env::var(env_name) {
            for suffix in [
                "llvm/lib",
                "native/llvm/lib",
                "default/openharmony/native/llvm/lib",
            ] {
                let lib_dir = PathBuf::from(&root).join(suffix).join(ohos_triple);
                if has_static_libcxx(&lib_dir) {
                    return Some(lib_dir);
                }
            }
        }
    }
    None
}

fn isolate_cxx_libs(lib_dir: &Path, subdir: &str) -> PathBuf {
    let out_dir = PathBuf::from(
        env::var("OUT_DIR").unwrap_or_else(|_| panic!("mmkv-sys: OUT_DIR is not set")),
    );
    let isolated_dir = out_dir.join(subdir);
    if let Err(err) = std::fs::create_dir_all(&isolated_dir) {
        panic!("mmkv-sys: failed to create isolated C++ runtime directory: {err}");
    }
    for name in ["libc++_static.a", "libc++abi.a"] {
        let src = lib_dir.join(name);
        let dst = isolated_dir.join(name);
        println!("cargo:rerun-if-changed={}", src.display());
        if let Err(err) = std::fs::copy(&src, &dst) {
            panic!(
                "mmkv-sys: failed to copy {} to {}: {err}",
                src.display(),
                dst.display()
            );
        }
    }
    isolated_dir
}

fn android_cxx_runtime_lib_dir(target: &str) -> Option<PathBuf> {
    let ndk_triple = android_ndk_triple(target)?;

    if let Ok(sysroot) = env::var("CARGO_NDK_SYSROOT_PATH") {
        let lib_dir = PathBuf::from(sysroot).join("usr/lib").join(ndk_triple);
        if has_static_libcxx(&lib_dir) {
            return Some(lib_dir);
        }
    }

    for env_name in [
        format!("CXX_{target}"),
        format!("CXX_{}", target.replace('-', "_")),
    ] {
        if let Ok(cxx) = env::var(&env_name)
            && let Some(prebuilt) = PathBuf::from(cxx).parent().and_then(Path::parent)
        {
            let lib_dir = prebuilt.join("sysroot/usr/lib").join(ndk_triple);
            if has_static_libcxx(&lib_dir) {
                return Some(lib_dir);
            }
        }
    }

    for env_name in ["ANDROID_NDK_HOME", "ANDROID_NDK_ROOT", "NDK_HOME"] {
        if let Ok(ndk_root) = env::var(env_name)
            && let Some(lib_dir) = android_lib_dir_from_ndk_root(Path::new(&ndk_root), ndk_triple)
        {
            return Some(lib_dir);
        }
    }

    if let Ok(clang_path) = env::var("CLANG_PATH")
        && let Some(ndk_root) = ndk_root_from_ancestor(Path::new(&clang_path))
        && let Some(lib_dir) = android_lib_dir_from_ndk_root(&ndk_root, ndk_triple)
    {
        return Some(lib_dir);
    }

    None
}

fn android_lib_dir_from_ndk_root(ndk_root: &Path, ndk_triple: &str) -> Option<PathBuf> {
    let prebuilt_root = ndk_root.join("toolchains/llvm/prebuilt");
    let entries = std::fs::read_dir(prebuilt_root).ok()?;
    for entry in entries.flatten() {
        let lib_dir = entry.path().join("sysroot/usr/lib").join(ndk_triple);
        if has_static_libcxx(&lib_dir) {
            return Some(lib_dir);
        }
    }
    None
}

fn ndk_root_from_ancestor(start: &Path) -> Option<PathBuf> {
    let mut current = if start.is_file() {
        start.parent()?
    } else {
        start
    };
    loop {
        if current
            .join("build/cmake/android.toolchain.cmake")
            .is_file()
        {
            return Some(current.to_path_buf());
        }
        current = current.parent()?;
    }
}

fn has_static_libcxx(dir: &Path) -> bool {
    dir.join("libc++_static.a").is_file() && dir.join("libc++abi.a").is_file()
}

fn android_ndk_triple(target: &str) -> Option<&'static str> {
    if target.starts_with("aarch64-linux-android") {
        Some("aarch64-linux-android")
    } else if target.starts_with("armv7-linux-androideabi") {
        Some("arm-linux-androideabi")
    } else if target.starts_with("i686-linux-android") {
        Some("i686-linux-android")
    } else if target.starts_with("x86_64-linux-android") {
        Some("x86_64-linux-android")
    } else {
        None
    }
}
