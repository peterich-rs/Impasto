# Camera

The camera plugin previews and captures still images on iOS, macOS, and Android. Request camera access before opening a session. Apple applications supply the camera usage description, and sandboxed macOS applications enable the camera entitlement.

```tsx
const camera = await openCamera({ facing: "back", resolution: "high" });
<CameraPreview session={camera} contentMode="cover" tapToFocus />;
const photo = await camera.capturePhoto({ output: "file" });
```

File output returns a path relative to the application's cache directory. Pass the path and the cache scope to `@impasto/file-system` to move or delete it. To retain an image, move it to documents or application support. The plugin removes generated camera JPEGs older than 24 hours on startup. An optional `targetPath` names a file inside the camera cache directory. Existing destinations cause an error. Byte output returns at most 4 MiB and rejects larger photos with `photo-too-large`.

`CameraPreview` supports `cover`, `contain`, and `fill`. It ignores taps in letterbox margins. `focusAtFrameUv` accepts normalized coordinates in the oriented frame after the layout crop has been accounted for. On cameras with fixed focus, exposure, zoom, or lighting, the corresponding controls can return an unsupported operation error.

Subscribe with `camera.watchQrCodes(signal)`. The native capture session enables luma analysis while the stream has listeners. Abort the subscription and call `camera.close()` when leaving the screen. The native-camera example displays the same source in two aspect ratios for focus testing.
