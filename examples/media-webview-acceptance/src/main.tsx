import { signal, cleanup, mount, compositionCapabilities, Overlay, Text, View, windowMetrics } from "impasto";
import { createAudioPlayer, type AudioPlayer } from "@impasto/audio";
import { createVideoPlayer, VideoView, type VideoPlayer } from "@impasto/video";
import { createWebViewController, WebView } from "@impasto/webview";

const clips = ["upright", "portrait90", "portrait270", "wide-pixel"] as const;
const browserSource = { html: `<meta name="viewport" content="width=device-width,initial-scale=1">
  <style>body { font: 16px system-ui; background: #e9eee5; color: #192521; }
  input { padding: 6px; } p { margin-block: 24px; }</style>
  <label>WebView input <input></label>
  <p>Scroll to compare the native view with the Impasto overlay.</p><p>WebView scroll end</p>` };

function Button(props: { label: string; onClick: () => void; disabled?: boolean }) {
  return <View class="rounded-md px-3 py-2 bg-slate-800" focusable={!props.disabled}
    role="button" accessibilityLabel={props.label} state={{ disabled: !!props.disabled }}
    onClick={() => { if (!props.disabled) props.onClick(); }}>
    <Text class="text-white">{props.label}</Text>
  </View>;
}

function MediaAcceptance() {
  const video = signal<VideoPlayer | undefined>(undefined);
  const status = signal("Choose a clip. The arrow should point up and the ring should be round.");
  const busy = signal(false);
  const dialog = signal(false);
  const composition = signal("Starting WebView");
  const browser = createWebViewController({ androidComposition: "scene" });
  void browser.ready.then(({ kind }) => {
    composition.set(compositionCapabilities(kind).sceneComposited
      ? "Scene-composited WebView" : "Native overlay WebView");
  }, error => composition.set(String(error)));
  let audio: AudioPlayer | undefined;
  let closed = false;
  cleanup(() => {
    closed = true;
    video()?.close();
    audio?.close();
    browser.close();
  });

  async function run(action: () => Promise<void>) {
    if (busy()) return;
    busy.set(true);
    try {
      await action();
    } catch (error) {
      if (!closed) status.set(String(error));
    } finally {
      if (!closed) busy.set(false);
    }
  }

  async function clip(name: string) {
    const player = video() ?? await createVideoPlayer({ focusPolicy: "none" });
    if (closed) { player.close(); return; }
    video.set(player);
    const metadata = await player.setSource({ uri: `asset:${name}.mp4` });
    await player.setLooping(true);
    await player.play();
    status.set(`${name} · ${metadata.width ?? 0} × ${metadata.height ?? 0}`);
  }

  async function tone() {
    audio ??= await createAudioPlayer({ focusPolicy: "mix" });
    if (closed) { audio.close(); return; }
    await audio.setSource({ uri: "asset:tone.wav" });
    await audio.play();
    status.set("Playing 440 Hz tone");
  }

  return (
    <View class="gap-2 p-4" style={{ width: windowMetrics().width, height: windowMetrics().height, backgroundColor: "#f5f6f4" }}>
      <Text style={{ fontSize: 22, color: "#192521" }}>Media playback</Text>
      <View style={{ flex: 1, backgroundColor: "#142533" }}>
        <If when={video()}>{(player) => <VideoView player={player()} style={{ width: "100%", height: "100%", objectFit: "contain" }} />}</If>
      </View>
      <Text style={{ color: "#293831" }}>{status()}</Text>
      <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
        {clips.map(name => <Button label={name} disabled={busy()} onClick={() => void run(() => clip(name))} />)}
        <Button label="Pause video" disabled={!video() || busy()} onClick={() => void run(async () => { await video()?.pause(); })} />
        <Button label="Play tone" disabled={busy()} onClick={() => void run(tone)} />
      </View>
      <Text style={{ color: "#293831" }}>{composition()}</Text>
      <WebView controller={browser} style={{ height: 104 }} source={browserSource} />
      <Button label="Open dialog over WebView" onClick={() => dialog.set(true)} />
      <If when={dialog()}>
        <Overlay class="absolute inset-0 items-center justify-center bg-black/50" onCancel={() => dialog.set(false)}>
          <View class="gap-3 rounded-lg bg-white p-5" role="dialog">
            <Text>WebView overlay</Text>
            <Button label="Close dialog" onClick={() => dialog.set(false)} />
          </View>
        </Overlay>
      </If>
    </View>
  );
}

mount(MediaAcceptance);
