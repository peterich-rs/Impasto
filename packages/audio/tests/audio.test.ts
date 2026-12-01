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

test("audio reports source failure, recovers with a new source and refuses work after close", async () => {
  const { player, playback } = mockAudioPlayer();
  const failures: string[] = [];
  try { await player.setSource({ uri: "invalid:resource" }); } catch (error) { failures.push(String(error)); }
  assert.equal(playback.current.state, "error");
  await player.setSource({ uri: "https://example.com/media" });
  assert.equal(playback.current.state, "ready");
  player.close();
  try { await player.play(); } catch (error) { failures.push(String(error)); }
  assert.equal(failures.length, 2);
  assert.equal(failures[0]?.includes("invalid-source"), true);
  assert.equal(failures[1]?.includes("closed"), true);
});
