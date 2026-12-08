import { signal, cleanup, mount, Text, View, windowMetrics } from "impasto";
import { Permission, openSystemSettings } from "@impasto/permissions";

import { CameraPreview, openCamera, type CameraSession } from "@impasto/camera";

function Button(props: { label: string; onClick: () => void; disabled?: boolean }) {
  return <View class="rounded-md px-3 py-2 bg-slate-800" focusable={!props.disabled}
    role="button" accessibilityLabel={props.label} state={{ disabled: !!props.disabled }}
    onClick={() => { if (!props.disabled) props.onClick(); }}>
    <Text class="text-white">{props.label}</Text>
  </View>;
}

function Scanner() {
  const session = signal<CameraSession | null>(null);
  const status = signal("Ready to scan");
  let scan: AbortController | undefined;

  function stop() {
    scan?.abort();
    scan = undefined;
    session()?.close();
    session.set(null);
  }

  cleanup(stop);

  function start() {
    if (scan) return;
    const abort = new AbortController();
    scan = abort;

    void (async () => {
      const permission = await Permission.camera?.request();
      if (abort.signal.aborted) return;
      if (permission !== "granted") {
        status.set("Camera permission is required");
        return;
      }
      const camera = await openCamera({ facing: "back" });
      if (abort.signal.aborted) {
        camera.close();
        return;
      }
      session.set(camera);
      status.set("Point the camera at a QR code");
      const reader = camera.watchQrCodes(abort.signal).getReader();
      try {
        while (!abort.signal.aborted) {
          const { value, done } = await reader.read();
          if (done) break;
          if (!abort.signal.aborted) status.set(value.text);
        }
      } finally {
        reader.releaseLock();
      }
    })().catch((error: unknown) => {
      if (!abort.signal.aborted) status.set(String(error));
    }).finally(() => {
      if (scan === abort) stop();
    });
  }

  function photo() {
    const camera = session();
    if (!camera) return;
    void camera.capturePhoto({ output: "file" }).then(
      (data) => { if (session() === camera) status.set(`${data.width} × ${data.height} JPEG · ${data.byteSize} bytes · ${data.filePath}`); },
      (error: unknown) => { if (session() === camera) status.set(String(error)); },
    );
  }

  return (
    <View class="gap-2.5 p-3" style={{ width: windowMetrics().width, height: windowMetrics().height }}>
      <View style={{ flex: 1 }}>
        <If when={session()}>{(camera) => <View style={{ flex: 1, gap: 8 }}>
            <CameraPreview session={camera()} contentMode="cover" tapToFocus style={{ flex: 1 }}
              onFocusError={error => status.set(String(error))} />
            <CameraPreview session={camera()} contentMode="contain" tapToFocus style={{ height: 120 }}
              onFocusError={error => status.set(String(error))} />
          </View>}</If>
      </View>
      <Text>{status()}</Text>
      <View style={{ flexDirection: "row", gap: 8 }}>
        <Button label="Check permission" onClick={() => void Permission.camera.status.then(
          value => status.set(`Camera access · ${value}`), error => status.set(String(error)))} />
        <Button label="Privacy settings" onClick={() => void openSystemSettings(Permission.camera).catch(
          error => status.set(String(error)))} />
      </View>
      <View style={{ flexDirection: "row", gap: 8 }}>
        <Button label="Open" onClick={start} />
        <Button label="Capture" onClick={photo} disabled={!session()} />
        <Button label="Close" onClick={stop} />
      </View>
    </View>
  );
}

mount(Scanner);
