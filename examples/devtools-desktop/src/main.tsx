import { AppRoot } from "@impasto/app";
import { createMemo } from "solid-js";
import { boot } from "@impasto/solid-renderer";
import { useTheme } from "@impasto/solid-ui";
import { Workbench } from "./shell/Workbench";
import { createWorkspace, Workspace } from "./state/workspace";
import { palette, themeColors, Tokens } from "./theme/tokens";

function Desktop() {
  const system = useTheme();
  const workspace = createWorkspace();
  const resolvedBrightness = createMemo<"dark" | "light">(() => {
    const selected = workspace.theme();
    return selected === "system" ? system().brightness : selected;
  });
  const tokens = createMemo(() => palette(resolvedBrightness()));
  const color = createMemo(() => themeColors(resolvedBrightness()));
  return (
    <AppRoot
      dismissKeyboardOnBackgroundTap={false}
      theme={{ brightness: workspace.theme(), density: "desktop", tokens: { color: color() } }}
    >
      <Workspace value={workspace}>
        <Tokens value={tokens}>
          <Workbench />
        </Tokens>
      </Workspace>
    </AppRoot>
  );
}

boot(Desktop);
