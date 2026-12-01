import { createRoot, createSignal } from "solid-js";
import { boot, scene } from "@impasto/solid-renderer";
import { Button, Dialog, Text, View } from "@impasto/solid-ui";

import { Menu } from "@impasto/solid-ui/primitives";

function App() {
  const [menu, setMenu] = createSignal(false);
  const [menuAnchor, setMenuAnchor] = createSignal<number | null>(null);
  const [open, setOpen] = createSignal(false);
  let trigger = 0;
  return (
    <View
      ref={(id) => {
        if (id)
          scene.bindKeymap(id, [{ key: "x", action: "outer" }], (action) =>
            scene.log("info", "focus:" + action),
          );
      }}
    >
      <Button
        label="Open"
        style={{ width: 80, height: 44 }}
        ref={(id) => {
          trigger = id ?? 0;
        }}
        onClick={() => setOpen(true)}
        onFocus={() =>
          scene.log("info", "focus:trigger-" + scene.isFocusVisible(trigger))
        }
      />
      <Dialog
        open={open()}
        onClose={() => setOpen(false)}
        onClosed={() =>
          scene.log("info", "focus:closed-" + (scene.focused() === trigger))
        }
      >
        <Button
          label="Within dialog"
          ref={setMenuAnchor}
          onClick={() => setMenu(true)}
        />
        <Menu.Root
          open={menu()}
          anchor={menuAnchor() ?? 0}
          onClose={() => {
            setMenu(false);
            scene.log("info", "focus:menu-close");
          }}
        >
          <Menu.Item
            label="Nested"
            onFocus={() => scene.log("info", "focus:menu-item")}
          />
        </Menu.Root>
      </Dialog>
    </View>
  );
}
createRoot(() => boot(App));
