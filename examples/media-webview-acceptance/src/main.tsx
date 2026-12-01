import { createSignal, onCleanup, Show } from "solid-js";
import { boot } from "@impasto/solid-renderer";
import { Button, Text, View } from "@impasto/solid-ui";
import { createAudioPlayer, type AudioPlayer } from "@impasto/audio";
import { createVideoPlayer, VideoView, type VideoPlayer } from "@impasto/video";
import { WebView } from "@impasto/webview";

const clips = ["upright", "portrait90", "portrait270", "wide-pixel"] as const;

function MediaAcceptance() {
  const [video, setVideo] = createSignal<VideoPlayer>();
  const [status, setStatus] = createSignal("Choose a clip. The arrow should point up and the ring should be round.");
  const [busy, setBusy] = createSignal(false);
  let audio: AudioPlayer | undefined;
  let closed = false;
  onCleanup(() => {
    closed = true;
    video()?.close();
    audio?.close();
  });

  async function run(action: () => Promise<void>) {
    if (busy()) return;
    setBusy(true);
    try {
      await action();
    } catch (error) {
      if (!closed) setStatus(String(error));
    } finally {
      if (!closed) setBusy(false);
    }
  }

  async function clip(name: string) {
    const player = video() ?? await createVideoPlayer({ focusPolicy: "none" });
    if (closed) { player.close(); return; }
    setVideo(player);
    const metadata = await player.setSource({ uri: `asset:${name}.mp4` });
    await player.setLooping(true);
    await player.play();
    setStatus(`${name} · ${metadata.width ?? 0} × ${metadata.height ?? 0}`);
  }

  async function tone() {
    audio ??= await createAudioPlayer({ focusPolicy: "mix" });
    if (closed) { audio.close(); return; }
    await audio.setSource({ uri: "asset:tone.wav" });
    await audio.play();
    setStatus("Playing 440 Hz tone");
  }

  return (
    <View style={{ flex: 1, padding: 16, gap: 8, backgroundColor: "#f5f6f4" }}>
      <Text style={{ fontSize: 22, color: "#192521" }}>Media playback</Text>
      <View style={{ flex: 1, backgroundColor: "#142533" }}>
        <Show when={video()}>{(player) => <VideoView player={player()} style={{ width: "100%", height: "100%", objectFit: "contain" }} />}</Show>
      </View>
      <Text style={{ color: "#293831" }}>{status()}</Text>
      <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
        {clips.map(name => <Button label={name} disabled={busy()} onClick={() => void run(() => clip(name))} />)}
        <Button label="Pause video" disabled={!video() || busy()} onClick={() => void run(async () => { await video()?.pause(); })} />
        <Button label="Play tone" disabled={busy()} onClick={() => void run(tone)} />
      </View>
      <WebView style={{ height: 96 }} source={{ html: '<meta name="viewport" content="width=device-width,initial-scale=1"><label>WebView focus <input aria-label="WebView input"></label>' }} />
    </View>
  );
}

boot(MediaAcceptance);
