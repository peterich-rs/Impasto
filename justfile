set shell := ["bash", "-euc"]

root := justfile_directory()
logo := root / "crates/embedder/macos/assets"

default:
    @just --list

# ---- Checks ----

fmt-check:
    cargo fmt --all -- --check

# Match CI lint gates: Linux checks workspace minus embedder-macos; macOS also checks embedder-macos.
clippy:
    cargo clippy --locked --manifest-path "{{root}}/Cargo.toml" --workspace --exclude impasto-embedder-macos --all-targets -- -D warnings
    cargo clippy --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-runtime-js --features gallery-tests --all-targets -- -D warnings
    @if [ "{{os()}}" = "macos" ]; then cargo clippy --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-embedder-macos --all-targets -- -D warnings; fi

declarations-check:
    cargo test --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-runtime-js declarations_match_native_exports

boundaries:
    python3 "{{root}}/tools/check-javascript-boundaries.py"
    python3 "{{root}}/tools/test-repo-invariants.py"

vsync-check:
    "{{root}}/tools/vsync-ownership/check.sh"

standard-check:
    cargo test --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-javascript --test standard_contract
    cargo run --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- analyze --standard

typecheck:
    cargo run --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- analyze --framework

check: fmt-check declarations-check boundaries clippy test test-ts standard-check typecheck
    @echo "check ok"

# ---- Tests ----

test:
    cargo test --locked --manifest-path "{{root}}/Cargo.toml" --workspace

# Framework TypeScript suite in headless QuickJS.
test-ts:
    cargo run --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- test --framework

gallery-test: gallery-dist
    cargo run --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- --project "{{root}}/examples/gallery" test

gallery-tests: gallery-dist
    cargo test --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-runtime-js --features gallery-tests tests::gallery_tests
    cargo test --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli --lib gallery_patch -- --ignored

raster-golden:
    IMPASTO_TEST_GPU=1 cargo test --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-raster --lib -- golden:: --test-threads=1

raster-golden-update:
    IMPASTO_TEST_GPU=1 IMPASTO_GOLDEN_UPDATE=1 cargo test --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-raster --lib -- golden::matrix_ --test-threads=1

coverage:
    cargo llvm-cov --manifest-path "{{root}}/Cargo.toml" --lcov --output-path "{{root}}/target/coverage/rust/lcov.info" --workspace

# ---- Examples & Desktop ----

# Build the standalone Gallery ESM for the example workflow.
gallery-dist:
    cargo run --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- --project "{{root}}/examples/gallery" pack src/quotes.tsx dist/quotes.js

host: gallery-dist
    cargo run --manifest-path "{{root}}/Cargo.toml" -p impasto-embedder-macos -- --title "Impasto Gallery" --js "{{root}}/examples/gallery/dist/quotes.js" "{{logo}}"

# Build and run the unified Impasto Showcase app and tests.
showcase-dist:
    cargo run --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- --project "{{root}}/examples/showcase" pack src/main.tsx dist/showcase.js

showcase: showcase-dist
    cargo run --manifest-path "{{root}}/Cargo.toml" -p impasto-embedder-macos -- --title "Impasto Showcase" --width 1120 --height 760 --js "{{root}}/examples/showcase/dist/showcase.js" "{{root}}/examples/showcase/assets"

showcase-test:
    cargo run --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- --project "{{root}}/examples/showcase" sync --platform macos
    cargo run --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- --project "{{root}}/examples/showcase" analyze --platform macos --deny-warnings
    cargo run --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- --project "{{root}}/examples/showcase" test

# Build and run the Glisse Liquid Glass component library showcase and tests.
glisse-dist:
    cargo run --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- --project "{{root}}/examples/glisse" pack src/main.tsx dist/glisse.js

glisse: glisse-dist
    cargo run --manifest-path "{{root}}/Cargo.toml" -p impasto-embedder-macos -- --title "Glisse — Liquid Glass for Impasto" --width 1240 --height 820 --js "{{root}}/examples/glisse/dist/glisse.js"

glisse-test:
    cargo run --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- --project "{{root}}/examples/glisse" sync --platform macos
    cargo run --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- --project "{{root}}/examples/glisse" analyze --platform macos --deny-warnings
    cargo run --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- --project "{{root}}/examples/glisse" test

# Build and run the Sakuga VFX anime-reactive component library showcase and tests.
sakuga-dist:
    cargo run --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- --project "{{root}}/examples/sakuga" pack src/main.tsx dist/sakuga.js

sakuga: sakuga-dist
    cargo run --manifest-path "{{root}}/Cargo.toml" -p impasto-embedder-macos -- --title "Sakuga VFX — Anime-Reactive UI for Impasto" --width 1280 --height 860 --js "{{root}}/examples/sakuga/dist/sakuga.js"

sakuga-test:
    cargo run --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- --project "{{root}}/examples/sakuga" sync --platform macos
    cargo run --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- --project "{{root}}/examples/sakuga" analyze --platform macos --deny-warnings
    cargo run --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- --project "{{root}}/examples/sakuga" test

# Unified benchmark suite and release microbenchmarks.
bench-test:
    cargo run --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- --project "{{root}}/examples/bench" sync --platform macos
    cargo run --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- --project "{{root}}/examples/bench" analyze --platform macos --deny-warnings
    cargo run --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- --project "{{root}}/examples/bench" test

bench-rust:
    cargo test --release --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-runtime-js --test bench -- --ignored --nocapture --test-threads=1
    cargo test --release --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-engine --lib bench_list_rebuild_offsets -- --ignored --nocapture
    cargo test --release --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-reactive bench_reactive_updates -- --ignored --nocapture
    cargo test --release --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-style --test bench -- --ignored --nocapture
    cargo test --release --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-style --lib bench_gradient_oklab -- --ignored --nocapture
    cargo test --release --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-javascript --test bench -- --ignored --nocapture --test-threads=1
    IMPASTO_TEST_GPU=1 cargo test --release --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-raster --test bench -- --ignored --nocapture --test-threads=1

[positional-arguments]
bench-jank *args:
    python3 "{{root}}/examples/bench/jank/jank.py" "$@"

# Check the standalone macOS DevTools client, navigation, and generated native bindings.
devtools-desktop:
    #!/usr/bin/env bash
    set -euo pipefail
    app="{{root}}/examples/devtools-desktop"
    cargo run --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- --project "$app" sync --platform macos
    CARGO_TARGET_DIR="{{root}}/target/devtools-core" cargo clippy --manifest-path "$app/rust/Cargo.toml" --config "$app/.impasto/cargo/.cargo/config.toml" --config "$app/.impasto/cargo/Cargo.toml" --all-targets -- -D warnings
    CARGO_TARGET_DIR="{{root}}/target/devtools-core" cargo test --manifest-path "$app/rust/Cargo.toml" --config "$app/.impasto/cargo/.cargo/config.toml" --config "$app/.impasto/cargo/Cargo.toml"
    cargo run --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- --project "$app" analyze --platform macos --deny-warnings
    cargo run --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- --project "$app" test

# Relocatable CLI, framework sources and pinned native TypeScript.
cli-dist:
    cargo run --locked --release --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- sdk-dist "{{root}}/target/cli-dist"

# ---- Mobile ----

ios-build-check:
    cargo run --locked --manifest-path "{{root}}/Cargo.toml" -p impasto-cli -- --project "{{root}}/examples/gallery" build ios --ios-simulator --debug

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

# Compile the plugins used by the acceptance apps on their native hosts.
media-build-check platform:
    #!/usr/bin/env bash
    set -euo pipefail
    case "{{platform}}" in
      macos) build=(build macos) ;;
      ios) build=(build ios --ios-simulator) ;;
      android) build=(build apk) ;;
      *) echo "Expected macos, ios, or android" >&2; exit 2 ;;
    esac
    for app in media-webview-acceptance native-camera; do
      cli=(cargo run --locked -p impasto-cli -- --project "{{root}}/examples/$app")
      "${cli[@]}" sync --platform "{{platform}}"
      "${cli[@]}" analyze --platform "{{platform}}" --deny-warnings
      "${cli[@]}" "${build[@]}"
    done
    if [[ "{{platform}}" == android ]]; then
      cargo test --locked -p impasto-cli --test commands audio_only_apk_prunes_video_and_webview -- --ignored
    fi
