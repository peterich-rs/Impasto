# Video

`createVideoPlayer(options?)` returns a window-owned player. Use `setSource({ uri })` for packaged assets, file URLs, or HTTPS streams, then display its texture with `VideoView`. Playback commands, events, and focus policies match the audio player. Durations and seek positions are in milliseconds.

```tsx
const player = await createVideoPlayer({ focusPolicy: "none" });
await player.setVolume(0);
await player.setSource({ uri: "asset:portrait90.mp4" });
<VideoView player={player} style={{ width: "100%", height: 240, objectFit: "contain" }} />;
await player.play();
```

Apple uses AVPlayer and a display-linked NV12 video output. Android uses Media3 with the host's external texture surface. Both paths preserve the display geometry of anamorphic content. Pause playback in background scenes and close the resource when the view is disposed. Use `mockVideoPlayer` from the `./testing` entry to drive a headless component test.
