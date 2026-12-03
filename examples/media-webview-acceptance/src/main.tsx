import { createSignal, onCleanup, Show } from "solid-js";
import { boot, scene } from "@impasto/solid-renderer";
import { Button, Dialog, OverlayRoot, Text, View } from "@impasto/solid-ui";
import { createAudioPlayer, type AudioPlayer } from "@impasto/audio";
import { createVideoPlayer, VideoView, type VideoPlayer } from "@impasto/video";
import { createWebViewController, WebView } from "@impasto/webview";

const clips = ["upright", "portrait90", "portrait270", "wide-pixel"] as const;
const browserSource = { html: `<meta name="viewport" content="width=device-width,initial-scale=1">
  <style>body { font: 16px system-ui; background: #e9eee5; color: #192521; }
  input { padding: 6px; } p { margin-block: 24px; }</style>
  <label>WebView input <input></label>
  <p>Scroll to compare the native view with the Impasto overlay.</p><p>WebView scroll end</p>` };

function MediaAcceptance() {
  const [video, setVideo] = createSignal<VideoPlayer>();
  const [status, setStatus] = createSignal("Choose a clip. The arrow should point up and the ring should be round.");
  const [busy, setBusy] = createSignal(false);
  const [dialog, setDialog] = createSignal(false);
  const [composition, setComposition] = createSignal("Starting WebView");
  const browser = createWebViewController({ androidComposition: "scene" });
  void browser.ready.then(({ kind }) => {
    setComposition(scene.compositionCapabilities?.(kind).sceneComposited
      ? "Scene-composited WebView" : "Native overlay WebView");
  }, error => setComposition(String(error)));
  let audio: AudioPlayer | undefined;
  let closed = false;
  onCleanup(() => {
    closed = true;
    video()?.close();
    audio?.close();
    browser.close();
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
    <OverlayRoot>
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
        <Text style={{ color: "#293831" }}>{composition()}</Text>
        <WebView controller={browser} style={{ height: 104 }} source={browserSource} />
        <Button label="Open dialog over WebView" onClick={() => setDialog(true)} />
        <Dialog open={dialog()} title="WebView overlay" onClose={() => setDialog(false)}>
          <Button label="Close dialog" onClick={() => setDialog(false)} />
        </Dialog>
      </View>
    </OverlayRoot>
  );
}

boot(MediaAcceptance);
