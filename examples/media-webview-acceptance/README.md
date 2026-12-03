# Native media acceptance app

This application links the Audio, Video and WebView plugins into a single window. Its clips and tone are local assets so the geometry and playback checks work offline.

From the repository root, run the application on a configured host with `impasto --project examples/media-webview-acceptance run -d macos`. Use `just media-build-check macos`, `just media-build-check ios` or `just media-build-check android` to build this app and the native camera example. The Android gate also inspects an audio-only release APK and requires the Android SDK, NDK and Rust Android targets.

| Control | Expected result |
| --- | --- |
| upright | The amber arrow points up, the ring is circular and the red corner is at top left. |
| portrait90 / portrait270 | Both containers have portrait-oriented samples with rotation metadata. The displayed picture matches upright. |
| wide-pixel | A 120 × 160 sample grid with 2:1 pixels produces the same 240 × 160 display geometry. |
| Play tone | A one-second 440 Hz tone plays alongside the silent video. |
| Pause video | The last video frame remains visible. |
| WebView focus | The HTML input accepts native text input. Clicking a playback button returns control to Impasto. |
| WebView overlay | Open the dialog while the page is visible. On a scene-composited Android host, the page remains visible beneath the scrim and receives taps again after closing the dialog. |

The example requests scene composition for Android. The status line reports the capability returned for the registered WebView. This path requires a hardware texture import backend. GLES and unsupported Android devices use the native rectangular overlay. Record the Android API level and renderer when reporting WebView pixel, focus, or accessibility results.

The macOS native-layer geometry and hit-testing fixture is also available through `tools/macos-composition-test.sh`. The camera example exercises live sensor orientation, still capture and focus mapping.
