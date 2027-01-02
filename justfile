set shell := ["bash", "-euc"]

root := justfile_directory()
logo := root / "crates/embedder/macos/assets"
cli := root / "tools/impasto-cli.sh"
dev_cli := root / "tools/impasto-dev.sh"

default:
    @just --list

# ---- Checks ----

fmt-check:
    cargo fmt --all -- --check

# Match CI lint gates across the consolidated workspace.
clippy:
    cargo clippy --locked --manifest-path "{{root}}/Cargo.toml" --workspace --all-targets -- -D warnings
    cargo clippy --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-javascript --features gallery-tests --all-targets -- -D warnings

declarations-check:
    cargo test --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-javascript declarations_match_native_exports

boundaries:
    @if command -v pyflakes >/dev/null 2>&1; then pyflakes "{{root}}/tools"; elif python3 -c "import pyflakes" >/dev/null 2>&1; then python3 -m pyflakes "{{root}}/tools"; else python3 -m py_compile "{{root}}"/tools/*.py "{{root}}/tools/control-impasto"; fi
    python3 "{{root}}/tools/check-javascript-boundaries.py"
    python3 "{{root}}/tools/test-repo-invariants.py"
    "{{root}}/tools/vsync-ownership/check.sh" --check-drift

vsync-check:
    "{{root}}/tools/vsync-ownership/check.sh"

standard-check:
    cargo test --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-javascript --test standard_contract
    "{{cli}}" analyze --standard

typecheck:
    "{{dev_cli}}" analyze --framework

check: fmt-check declarations-check boundaries clippy test test-ts standard-check typecheck
    @echo "check ok"

# ---- Tests ----

test:
    cargo test --locked --manifest-path "{{root}}/Cargo.toml" --workspace

# Framework TypeScript suite in headless QuickJS.
test-ts:
    "{{dev_cli}}" test --framework

gallery-test: gallery-dist
    "{{dev_cli}}" --project "{{root}}/examples/gallery" test

gallery-tests: gallery-dist
    cargo test --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-javascript --features gallery-tests gallery_tests
    cargo test --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli --lib gallery_patch -- --ignored

raster-golden:
    IMPASTO_TEST_GPU=1 cargo test --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-engine --features raster --test raster_golden_suite -- golden:: --test-threads=1

raster-golden-update:
    IMPASTO_TEST_GPU=1 IMPASTO_GOLDEN_UPDATE=1 cargo test --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-engine --features raster --test raster_golden_suite -- golden::matrix_ --test-threads=1

coverage:
    cargo llvm-cov --manifest-path "{{root}}/Cargo.toml" --lcov --output-path "{{root}}/target/coverage/rust/lcov.info" --workspace

# ---- Examples & Desktop ----

# Build the standalone Gallery ESM for the example workflow.
gallery-dist:
    "{{cli}}" --project "{{root}}/examples/gallery" pack src/quotes.tsx dist/quotes.js

host: gallery-dist
    cargo run --manifest-path "{{root}}/Cargo.toml" -p impasto-dev-host --bin macos -- --title "Impasto Gallery" --js "{{root}}/examples/gallery/dist/quotes.js" "{{logo}}"

# Interactive SkSL material studies in the macOS Metal host.
studio:
    "{{cli}}" --project "{{root}}/examples/showcase" pack src/studio/main.tsx dist/studio.js
    cargo run --manifest-path "{{root}}/Cargo.toml" -p impasto-dev-host --bin macos -- --title "Impasto Studio" --width 1120 --height 630 --min-width 760 --min-height 430 --js "{{root}}/examples/showcase/dist/studio.js"

# Build and run the unified Impasto Showcase app and tests.
showcase-dist:
    "{{cli}}" --project "{{root}}/examples/showcase" pack src/main.tsx dist/showcase.js

showcase: showcase-dist
    cargo run --manifest-path "{{root}}/Cargo.toml" -p impasto-dev-host --bin macos -- --title "Impasto Showcase" --width 1120 --height 760 --js "{{root}}/examples/showcase/dist/showcase.js" "{{root}}/examples/showcase/assets"

showcase-test:
    "{{cli}}" --project "{{root}}/examples/showcase" sync --platform macos
    "{{cli}}" --project "{{root}}/examples/showcase" analyze --platform macos --deny-warnings
    "{{dev_cli}}" --project "{{root}}/examples/showcase" test

# Build and run the Glisse Liquid Glass component library showcase and tests.
glisse-dist:
    "{{cli}}" --project "{{root}}/examples/glisse" pack src/main.tsx dist/glisse.js

glisse: glisse-dist
    cargo run --manifest-path "{{root}}/Cargo.toml" -p impasto-dev-host --bin macos -- --title "Glisse — Liquid Glass for Impasto" --width 1240 --height 820 --js "{{root}}/examples/glisse/dist/glisse.js"

glisse-test:
    "{{cli}}" --project "{{root}}/examples/glisse" sync --platform macos
    "{{cli}}" --project "{{root}}/examples/glisse" analyze --platform macos --deny-warnings
    "{{dev_cli}}" --project "{{root}}/examples/glisse" test

# Build and run the Sakuga VFX anime-reactive component library showcase and tests.
sakuga-dist:
    "{{cli}}" --project "{{root}}/examples/sakuga" pack src/main.tsx dist/sakuga.js

sakuga: sakuga-dist
    cargo run --manifest-path "{{root}}/Cargo.toml" -p impasto-dev-host --bin macos -- --title "Sakuga VFX — Anime-Reactive UI for Impasto" --width 1280 --height 860 --js "{{root}}/examples/sakuga/dist/sakuga.js"

sakuga-test:
    "{{cli}}" --project "{{root}}/examples/sakuga" sync --platform macos
    "{{cli}}" --project "{{root}}/examples/sakuga" analyze --platform macos --deny-warnings
    "{{dev_cli}}" --project "{{root}}/examples/sakuga" test

# Build and launch the unified 12 iOS Layouts & Motion benchmark app on macOS.
bench-dist:
    "{{cli}}" --project "{{root}}/examples/bench" pack src/main.tsx dist/bench.js

bench: bench-dist
    cargo run --manifest-path "{{root}}/Cargo.toml" -p impasto-dev-host --bin macos -- --title "Impasto Benchmark — 12 iOS Layouts & Motion" --width 1220 --height 920 --js "{{root}}/examples/bench/dist/bench.js" "{{logo}}"

# Unified benchmark suite and release microbenchmarks.
bench-test:
    "{{cli}}" --project "{{root}}/examples/bench" sync --platform macos
    "{{cli}}" --project "{{root}}/examples/bench" analyze --platform macos --deny-warnings
    "{{dev_cli}}" --project "{{root}}/examples/bench" test

# Compare JS timer and compositor motion during a busy JS callback on macOS.
motion-lab:
    "{{cli}}" --project "{{root}}/examples/bench" pack src/stall.tsx dist/stall.js
    cargo run --manifest-path "{{root}}/Cargo.toml" -p impasto-dev-host --bin macos -- --title "Impasto Motion Lab" --width 760 --height 560 --js "{{root}}/examples/bench/dist/stall.js"

bench-alloc:
    cargo test --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-engine --test alloc_counts -- --nocapture
    cargo test --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-engine --features raster --test raster_alloc_counts -- --nocapture
    cargo test --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-javascript --features ffi-counters --test steady_alloc_counts -- --nocapture

bench-rust:
    cargo test --release --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-javascript --test session_bench -- --ignored --nocapture --test-threads=1
    cargo test --release --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-engine --test bench -- --ignored --nocapture --test-threads=1
    cargo test --release --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-engine --lib bench_list_rebuild_offsets -- --ignored --nocapture
    cargo test --release --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-javascript bench_reactive_updates -- --ignored --nocapture
    cargo test --release --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-engine --test style_bench -- --ignored --nocapture
    cargo test --release --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-engine --lib bench_gradient_oklab -- --ignored --nocapture
    cargo test --release --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-javascript --test bench -- --ignored --nocapture --test-threads=1
    IMPASTO_TEST_GPU=1 cargo test --release --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-engine --features raster --test raster_bench -- --ignored --nocapture --test-threads=1

[positional-arguments]
bench-jank *args:
    python3 "{{root}}/examples/bench/jank/jank.py" "$@"

# Check the standalone macOS DevTools client, navigation, and generated native bindings.
devtools-desktop:
    #!/usr/bin/env bash
    set -euo pipefail
    app="{{root}}/examples/devtools-desktop"
    "{{cli}}" --project "$app" sync --platform macos
    CARGO_TARGET_DIR="{{root}}/target/devtools-core" cargo clippy --manifest-path "$app/rust/Cargo.toml" --config "$app/.impasto/cargo/.cargo/config.toml" --config "$app/.impasto/cargo/Cargo.toml" --all-targets -- -D warnings
    CARGO_TARGET_DIR="{{root}}/target/devtools-core" cargo test --manifest-path "$app/rust/Cargo.toml" --config "$app/.impasto/cargo/.cargo/config.toml" --config "$app/.impasto/cargo/Cargo.toml"
    "{{cli}}" --project "$app" analyze --platform macos --deny-warnings
    "{{dev_cli}}" --project "$app" test

# Relocatable CLI, framework sources and pinned native TypeScript.
cli-dist:
    cargo run --locked --release --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- sdk-dist "{{root}}/target/cli-dist"

# ---- Cross-Compilation (Zig / cargo-zigbuild / cargo-xwin) ----

# Diagnose local cross-compilation tools and installed Rust targets.
cross-doctor:
    "{{root}}/tools/cross-build.sh" doctor

# Install Rust cross-compilation targets (pass --all or explicit triples).
[positional-arguments]
cross-setup *args:
    "{{root}}/tools/cross-build.sh" setup "$@"

# Cross-check a target without linking (e.g. `just cross-check aarch64-unknown-linux-gnu`).
[positional-arguments]
cross-check target *args:
    "{{root}}/tools/cross-build.sh" check "$@"

# Cross-compile impasto-cli for a target (e.g. `just cross-cli x86_64-unknown-linux-gnu --release --verify`).
[positional-arguments]
cross-cli target *args:
    "{{root}}/tools/cross-build.sh" build "$@"

# Cross-compile and verify all Linux CLI targets (GNU glibc 2.28 + static musl).
[positional-arguments]
cross-linux-all *args:
    "{{root}}/tools/cross-build.sh" build x86_64-unknown-linux-gnu --verify "$@"
    "{{root}}/tools/cross-build.sh" build aarch64-unknown-linux-gnu --verify "$@"
    "{{root}}/tools/cross-build.sh" build x86_64-unknown-linux-musl --verify "$@"
    "{{root}}/tools/cross-build.sh" build aarch64-unknown-linux-musl --verify "$@"

# ---- Mobile ----

# (experimental) Build the engine with the prebuilt ARM64 OpenHarmony Skia libraries.
ohos-engine:
    python3 "{{root}}/tools/ohos-skia.py" build

# (experimental) Cross-link the engine raster tests with the ARM64 OpenHarmony Skia archive.
ohos-skia-check:
    python3 "{{root}}/tools/ohos-skia.py" check

# (experimental) Build the ARM64 OpenHarmony verification HAP (debug) and validate its ELF/package layout.
ohos-build-check: gallery-dist
    #!/usr/bin/env bash
    set -euo pipefail
    sdk="${OHOS_NDK_HOME:-${DEVECO_SDK_HOME:-}}"
    if [[ -z "$sdk" ]]; then
      for candidate in \
        "/Applications/DevEco-Studio.app/Contents/sdk/default/openharmony" \
        "$HOME/Library/OpenHarmony/Sdk/6.1.1-LTS" \
        "$HOME/Library/OpenHarmony/Sdk/5.0.0-Release"; do
        if [[ -d "$candidate/native" ]]; then
          sdk="$candidate"
          break
        fi
      done
    fi
    if [[ -z "$sdk" || ! -d "$sdk/native" ]]; then
      echo "OpenHarmony SDK not found; set OHOS_NDK_HOME or DEVECO_SDK_HOME" >&2
      exit 1
    fi
    export OHOS_NDK_HOME="$sdk"
    python3 "{{root}}/tools/ohos-skia.py" dev-host --profile debug
    hap_root="{{root}}/examples/gallery/ohos"
    mkdir -p "$hap_root/entry/libs/arm64-v8a" "$hap_root/entry/src/main/resources/rawfile"
    cp "{{root}}/target/aarch64-unknown-linux-ohos/debug/libimpasto_dev_host.so" "$hap_root/entry/libs/arm64-v8a/libimpasto.so"
    "$sdk/native/llvm/bin/llvm-strip" "$hap_root/entry/libs/arm64-v8a/libimpasto.so"
    cp "$sdk/native/llvm/lib/aarch64-linux-ohos/libc++_shared.so" "$hap_root/entry/libs/arm64-v8a/libc++_shared.so"
    rm -f "$hap_root/entry/src/main/resources/rawfile/app.bin"
    cp "{{root}}/examples/gallery/dist/quotes.js" "$hap_root/entry/src/main/resources/rawfile/app.js"
    deveco_tools="/Applications/DevEco-Studio.app/Contents/tools"
    if [[ -d "$deveco_tools" ]]; then
      export PATH="$deveco_tools/node/bin:$deveco_tools/ohpm/bin:$deveco_tools/hvigor/bin:$PATH"
      export DEVECO_SDK_HOME="${DEVECO_SDK_HOME:-/Applications/DevEco-Studio.app/Contents/sdk}"
    fi
    (cd "$hap_root" && ohpm install && hvigorw assembleHap --mode module -p product=default -p buildMode=debug --no-daemon)
    hap_file="$hap_root/entry/build/default/outputs/default/entry-default-signed.hap"
    if [[ ! -f "$hap_file" ]]; then
      hap_file="$hap_root/entry/build/default/outputs/default/entry-default-unsigned.hap"
    fi
    python3 "{{root}}/tools/check-ohos-package.py" "$hap_file" --max-needed-api 12 --expect-min-api 12 --expect-build-mode debug

# (experimental) Build the ARM64 OpenHarmony production Release HAP (opt-level=3, fat LTO, IQJS bytecode app.bin).
ohos-release:
    #!/usr/bin/env bash
    set -euo pipefail
    "{{cli}}" --project "{{root}}/examples/gallery" pack src/quotes.tsx dist/quotes.bin --release
    sdk="${OHOS_NDK_HOME:-${DEVECO_SDK_HOME:-}}"
    if [[ -z "$sdk" ]]; then
      for candidate in \
        "/Applications/DevEco-Studio.app/Contents/sdk/default/openharmony" \
        "$HOME/Library/OpenHarmony/Sdk/6.1.1-LTS" \
        "$HOME/Library/OpenHarmony/Sdk/5.0.0-Release"; do
        if [[ -d "$candidate/native" ]]; then
          sdk="$candidate"
          break
        fi
      done
    fi
    if [[ -z "$sdk" || ! -d "$sdk/native" ]]; then
      echo "OpenHarmony SDK not found; set OHOS_NDK_HOME or DEVECO_SDK_HOME" >&2
      exit 1
    fi
    export OHOS_NDK_HOME="$sdk"
    python3 "{{root}}/tools/ohos-skia.py" dev-host --profile release
    hap_root="{{root}}/examples/gallery/ohos"
    mkdir -p "$hap_root/entry/libs/arm64-v8a" "$hap_root/entry/src/main/resources/rawfile"
    cp "{{root}}/target/aarch64-unknown-linux-ohos/release/libimpasto_dev_host.so" "$hap_root/entry/libs/arm64-v8a/libimpasto.so"
    "$sdk/native/llvm/bin/llvm-strip" "$hap_root/entry/libs/arm64-v8a/libimpasto.so"
    cp "$sdk/native/llvm/lib/aarch64-linux-ohos/libc++_shared.so" "$hap_root/entry/libs/arm64-v8a/libc++_shared.so"
    rm -f "$hap_root/entry/src/main/resources/rawfile/app.js"
    cp "{{root}}/examples/gallery/dist/quotes.bin" "$hap_root/entry/src/main/resources/rawfile/app.bin"
    deveco_tools="/Applications/DevEco-Studio.app/Contents/tools"
    if [[ -d "$deveco_tools" ]]; then
      export PATH="$deveco_tools/node/bin:$deveco_tools/ohpm/bin:$deveco_tools/hvigor/bin:$PATH"
      export DEVECO_SDK_HOME="${DEVECO_SDK_HOME:-/Applications/DevEco-Studio.app/Contents/sdk}"
    fi
    (cd "$hap_root" && ohpm install && hvigorw assembleHap --mode module -p product=default -p buildMode=release --no-daemon)
    hap_file="$hap_root/entry/build/default/outputs/default/entry-default-signed.hap"
    if [[ ! -f "$hap_file" ]]; then
      hap_file="$hap_root/entry/build/default/outputs/default/entry-default-unsigned.hap"
    fi
    python3 "{{root}}/tools/check-ohos-package.py" "$hap_file" --max-needed-api 12 --expect-min-api 12 --expect-build-mode release --expect-bytecode

# (experimental) Build the ARM64 OpenHarmony Release-Profile HAP (opt-level=3 + line-tables-only for HiPerf/HiTrace).
ohos-profile:
    #!/usr/bin/env bash
    set -euo pipefail
    "{{cli}}" --project "{{root}}/examples/gallery" pack src/quotes.tsx dist/quotes.bin --release
    sdk="${OHOS_NDK_HOME:-${DEVECO_SDK_HOME:-}}"
    if [[ -z "$sdk" ]]; then
      for candidate in \
        "/Applications/DevEco-Studio.app/Contents/sdk/default/openharmony" \
        "$HOME/Library/OpenHarmony/Sdk/6.1.1-LTS" \
        "$HOME/Library/OpenHarmony/Sdk/5.0.0-Release"; do
        if [[ -d "$candidate/native" ]]; then
          sdk="$candidate"
          break
        fi
      done
    fi
    if [[ -z "$sdk" || ! -d "$sdk/native" ]]; then
      echo "OpenHarmony SDK not found; set OHOS_NDK_HOME or DEVECO_SDK_HOME" >&2
      exit 1
    fi
    export OHOS_NDK_HOME="$sdk"
    python3 "{{root}}/tools/ohos-skia.py" dev-host --profile release-profile
    hap_root="{{root}}/examples/gallery/ohos"
    mkdir -p "$hap_root/entry/libs/arm64-v8a" "$hap_root/entry/src/main/resources/rawfile"
    cp "{{root}}/target/aarch64-unknown-linux-ohos/release-profile/libimpasto_dev_host.so" "$hap_root/entry/libs/arm64-v8a/libimpasto.so"
    cp "$sdk/native/llvm/lib/aarch64-linux-ohos/libc++_shared.so" "$hap_root/entry/libs/arm64-v8a/libc++_shared.so"
    rm -f "$hap_root/entry/src/main/resources/rawfile/app.js"
    cp "{{root}}/examples/gallery/dist/quotes.bin" "$hap_root/entry/src/main/resources/rawfile/app.bin"
    deveco_tools="/Applications/DevEco-Studio.app/Contents/tools"
    if [[ -d "$deveco_tools" ]]; then
      export PATH="$deveco_tools/node/bin:$deveco_tools/ohpm/bin:$deveco_tools/hvigor/bin:$PATH"
      export DEVECO_SDK_HOME="${DEVECO_SDK_HOME:-/Applications/DevEco-Studio.app/Contents/sdk}"
    fi
    (cd "$hap_root" && ohpm install && hvigorw assembleHap --mode module -p product=default -p buildMode=release --no-daemon)
    hap_file="$hap_root/entry/build/default/outputs/default/entry-default-signed.hap"
    if [[ ! -f "$hap_file" ]]; then
      hap_file="$hap_root/entry/build/default/outputs/default/entry-default-unsigned.hap"
    fi
    python3 "{{root}}/tools/check-ohos-package.py" "$hap_file" --max-needed-api 12 --expect-min-api 12 --expect-build-mode release --expect-bytecode

ios-build-check:
    "{{cli}}" --project "{{root}}/examples/gallery" build ios --ios-simulator --debug

[positional-arguments]
ios-sim-test *args:
    "{{root}}/tools/ios-sim-test.sh" "$@"

[positional-arguments]
ios-composition-test udid *args:
    "{{root}}/tools/ios-composition-test.sh" "$@"

# Debug APK. Gradle runs cargo build without --release.
# Needs the Android NDK and both Android Rust targets.
android:
    "{{root}}/crates/embedder/android/apk/gradlew" -p "{{root}}/crates/embedder/android/apk" :app:assembleDebug

android-build-check:
    "{{root}}/crates/embedder/android/apk/gradlew" -p "{{root}}/crates/embedder/android/apk" :app:assembleDebug :app:lintDebug
    ABI_LIST="${ORG_GRADLE_PROJECT_impastoAbis:-}" python3 "{{root}}/tools/check-android-package.py" "{{root}}/crates/embedder/android/apk/app/build/outputs/apk/debug/app-debug.apk"

# Local verification on one Android device or emulator with test package cleanup.
android-device-test:
    #!/usr/bin/env bash
    set -euo pipefail
    serial="$(adb get-serialno)"
    cleanup() {
        local status=$?
        local installed
        trap - EXIT
        if ! installed="$(adb -s "$serial" shell pm list packages)"; then
            echo "Failed to connect to ${serial}; could not clean up Android test packages" >&2
            exit 1
        fi
        for package in dev.impasto.host.verification.test dev.impasto.host.verification; do
            if grep -Fxq "package:$package" <<< "$installed"; then
                adb -s "$serial" uninstall "$package" || status=1
            fi
        done
        exit "$status"
    }
    trap cleanup EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    ANDROID_SERIAL="$serial" "{{root}}/crates/embedder/android/apk/gradlew" -p "{{root}}/crates/embedder/android/apk" \
        -PimpastoVerification=true -Pandroid.testInstrumentationRunnerArguments.impastoTestVulkan="${IMPASTO_TEST_VULKAN:-true}" \
        :app:connectedDebugAndroidTest

# Release APK. Gradle runs cargo build --release. Signed with the debug keystore.
android-release:
    "{{root}}/crates/embedder/android/apk/gradlew" -p "{{root}}/crates/embedder/android/apk" -PimpastoLocalSigning=true :app:assembleRelease

# Validate and unit-test the SDK Android Gradle dual plugins.
gradle-plugin-test:
    "{{root}}/crates/cli/gradle/gradlew" -p "{{root}}/crates/cli/gradle" test validatePlugins

# Compile the plugins used by the acceptance apps on their native hosts (ohos is experimental).
media-build-check platform:
    #!/usr/bin/env bash
    set -euo pipefail
    case "{{platform}}" in
      macos) build=(build macos) ;;
      ios) build=(build ios --ios-simulator) ;;
      android) build=(build apk) ;;
      ohos) build=(build hap) ;;
      *) echo "Expected macos, ios, android, or ohos" >&2; exit 2 ;;
    esac
    for app in media-webview-acceptance native-camera; do
      cli=("{{cli}}" --project "{{root}}/examples/$app")
      "${cli[@]}" sync --platform "{{platform}}"
      "${cli[@]}" analyze --platform "{{platform}}" --deny-warnings
      "${cli[@]}" "${build[@]}"
    done
    if [[ "{{platform}}" == android ]]; then
      cargo test --locked -p impasto-cli --test commands audio_only_apk_prunes_video_and_webview -- --ignored
    fi
