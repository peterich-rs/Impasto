import { AppRoot } from "@impasto/app";
import { createMemo } from "solid-js";
import { boot } from "@impasto/solid-renderer";
import { useTheme } from "@impasto/solid-ui";
import { Workbench } from "./shell/Workbench";
import { createWorkspace, Workspace } from "./state/workspace";
import { palette, Tokens } from "./theme/tokens";

function Desktop() {
  const system = useTheme();
  const workspace = createWorkspace();
  const tokens = createMemo(() => {
    const selected = workspace.theme();
    return palette(selected === "system" ? system().brightness : selected);
  });
  return (
    <AppRoot
      dismissKeyboardOnBackgroundTap={false}
      theme={{ brightness: workspace.theme(), density: "desktop" }}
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
