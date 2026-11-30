import { createRoot } from "solid-js";
import { boot, scene } from "@impasto/solid-renderer";
import { Text, View } from "@impasto/solid-ui";

const log = (message: string) => scene.log("info", "route:" + message);
createRoot(() =>
  boot(() => (
    <View
      style={{ width: 120, height: 80 }}
      onPointerEnter={() => log("enter")}
      onPointerLeave={() => log("leave")}
      onWheel={(dx, dy, event) => {
        event.preventDefault();
        log("wheel:" + dx + "," + dy);
      }}
      onClickCapture={() => log("capture")}
      onClick={() => log("row")}
    >
      <View
        style={{ width: 40, height: 20 }}
        onClick={(e) => {
          log("child");
          e.stopPropagation();
        }}
      >
        <Text>Label</Text>
      </View>
      <View
        style={{ width: 5, height: 20 }}
        onPointerDown={(e) => {
          scene.setPointerCapture(e.currentTarget, e.pointerId);
          log("down");
        }}
        onPointerMove={(e) => log("move:" + e.localX)}
        onPointerUp={() => log("up")}
        onPointerCancel={() => log("cancel")}
      />
    </View>
  )),
);
