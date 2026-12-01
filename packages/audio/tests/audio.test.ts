import { assert, test } from "impasto:test";
import { mockAudioPlayer } from "../src/testing";

test("audio playback publishes transitions, seeks, loops, and closes the stream", async () => {
  const { player, playback } = mockAudioPlayer({ durationMs: 100 });
  const reader = player.watchEvents().getReader();
  assert.equal((await reader.read()).value?.state, "idle");
  await player.setSource({ uri: "asset:sample" });
  assert.equal((await reader.read()).value?.state, "loading");
  assert.equal((await reader.read()).value?.state, "ready");
  await player.play();
  await player.seek(75);
  await player.setLooping(true);
  playback.advance(50);
  assert.equal(playback.current.positionMs, 25);
  playback.interrupt(true);
  await player.pause();
  playback.interrupt(false);
  assert.equal(playback.current.state, "paused");
  await player.play();
  await player.setLooping(false);
  playback.advance(100);
  assert.equal(playback.current.state, "ended");
  player.close();
  while (!(await reader.read()).done) { /* consume queued events */ }
  reader.releaseLock();
});
