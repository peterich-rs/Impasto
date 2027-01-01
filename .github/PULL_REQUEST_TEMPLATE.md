## Summary

<!-- Describe what this PR changes and why. -->

## Related Issue

<!-- Fixes #<issue> -->

## Verification

- [ ] `just check` passes locally
- [ ] Platform and ownership checks run if applicable (`just vsync-check`, `cargo test --locked -p impasto-dev-host`, `just ios-build-check`, `just android-build-check`, `cargo test --locked -p impasto-engine --features raster`; OHOS recipes are experimental)
- [ ] Evergreen documentation in `docs/` updated if behavior or public APIs changed (no one-off implementation plans committed to `docs/`)
- [ ] For migrations, retired names, tasks, and directories were removed and affected app configuration was refreshed with `impasto sync`
