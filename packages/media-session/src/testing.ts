import type { MediaMetadata, MediaPlayer, MediaSource, PlaybackEvent, PlaybackState } from "./index";

/** Deterministic playback clock for headless component and resource contract tests. */
export function mockPlayback(metadata: MediaMetadata = { durationMs: 60_000 }) {
  let state: PlaybackState = "idle";
  let positionMs = 0, desired = false, interrupted = false, looping = false, closed = false;
  let rate = 1, volume = 1;
  const subscribers = new Map<ReadableStreamDefaultController<PlaybackEvent>, () => void>();
  function active() { if (closed) throw new Error("[media:closed] Player closed"); }
  function snapshot(): PlaybackEvent { return { state, positionMs, ...metadata }; }
  function publish(next: PlaybackState) {
    state = next;
    const event = snapshot();
    for (const controller of subscribers.keys()) controller.enqueue(event);
  }
  function reconcile() { publish(desired && !interrupted ? "playing" : "paused"); }
  const player: MediaPlayer = {
    async setSource(source: MediaSource) {
      active(); publish("loading");
      if (!/^(asset:.+|file:\/\/.+|https:\/\/.+)$/.test(source.uri)) {
        publish("error");
        throw new Error("[media:invalid-source] Expected an asset, file, or HTTPS URL");
      }
      positionMs = 0; publish("ready"); if (desired) reconcile();
      return metadata;
    },
    async play() { active(); desired = true; if (state === "ended") positionMs = 0; reconcile(); },
    async pause() { active(); desired = false; reconcile(); },
    async seek(ms) {
      active(); if (!Number.isSafeInteger(ms) || ms < 0) throw new RangeError("Invalid seek position");
      positionMs = Math.min(ms, metadata.durationMs ?? ms); publish(state);
    },
    async setVolume(value) { active(); if (!(value >= 0 && value <= 1)) throw new RangeError("Invalid volume"); volume = value; },
    async setRate(value) { active(); if (!(Number.isFinite(value) && value > 0)) throw new RangeError("Invalid rate"); rate = value; },
    async setLooping(value) { active(); looping = value; },
    watchEvents(signal) {
      active();
      let retire: (() => void) | undefined;
      return new ReadableStream<PlaybackEvent>({
        start(controller) {
          const abort = () => { retire?.(); controller.error(signal?.reason); };
          if (signal?.aborted) { controller.error(signal.reason); return; }
          retire = () => { subscribers.delete(controller); signal?.removeEventListener("abort", abort); };
          subscribers.set(controller, retire);
          signal?.addEventListener("abort", abort, { once: true });
          controller.enqueue(snapshot());
        },
        cancel() { retire?.(); },
      });
    },
    close() {
      if (closed) return;
      closed = true; desired = false;
      for (const [controller, retire] of subscribers) { retire(); controller.close(); }
    },
  };
  return {
    player,
    get current() { return snapshot(); },
    get volume() { return volume; },
    interrupt(value: boolean) { active(); interrupted = value; reconcile(); },
    advance(ms: number) {
      active();
      if (state !== "playing") return;
      positionMs += ms * rate;
      const duration = metadata.durationMs;
      if (duration !== undefined && positionMs >= duration) {
        if (looping && duration > 0) positionMs %= duration;
        else { positionMs = duration; desired = false; publish("ended"); return; }
      }
      publish("playing");
    },
  };
}
