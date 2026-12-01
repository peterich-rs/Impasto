# Audio

`createAudioPlayer({ focusPolicy })` creates a window-owned audio player on Android, iOS, and macOS. Call `setSource({ uri })` with an HTTPS URL, a file URL, or a packaged media resource such as `asset:tone.wav`. The promise resolves when the native player is ready. Durations and seek positions are in milliseconds.

```ts
const player = await createAudioPlayer({ focusPolicy: "exclusive" });
await player.setSource({ uri: "asset:tone.wav" });
await player.play();
```

Stream state changes with `watchEvents(signal)` and call `close()` to release the player. The focus policies are `exclusive`, `mix`, `duck`, and `none`. Pausing during an interruption clears playback intent. The session stays paused when focus returns. Configure iOS session routing and mixing with `configureAudioSession({ category: "playback", mixWithOthers: true })`.

The `./testing` entry exports `mockAudioPlayer` with a deterministic clock and interruption controls.
