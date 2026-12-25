# Keep Impasto host and JNI entry points when R8/ProGuard minification is enabled.
-keep class dev.impasto.host.** { *; }
-keep class dev.impasto.runner.GeneratedPluginRegistrant { *; }
