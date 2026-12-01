import { createRoot, createSignal } from "solid-js";
import { boot, scene } from "@impasto/solid-renderer";
import { Button, View } from "@impasto/solid-ui";
import { Menu } from "@impasto/solid-ui/primitives";

function Demo() {
  const [open, setOpen] = createSignal(false);
  const [anchor, setAnchor] = createSignal<number | null>(null);
  const log = (value: string) => scene.log("info", "menu:" + value);
  return (
    <View>
      <Button
        ref={setAnchor}
        label="Actions"
        style={{
          width: 100,
          height: 44,
          backgroundColor: "#334455",
          _hover: { backgroundColor: "#114422" },
        }}
        onClick={() => setOpen(true)}
      />
      <Menu.Root
        open={open()}
        anchor={anchor() ?? 0}
        onClose={() => {
          log("close");
          setOpen(false);
        }}
      >
        <Menu.Item label="Apply" onFocus={() => log("apply")} />
        <Menu.Item label="Build" onFocus={() => log("build")} />
      </Menu.Root>
    </View>
  );
}
createRoot(() => boot(Demo));
