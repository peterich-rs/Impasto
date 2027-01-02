import { computed, effect, mount, platformSettings, setColorScheme, setFrameRatePolicy } from "impasto";
import { Workbench } from "./shell/Workbench";
import { createWorkspace, Workspace } from "./state/workspace";
import { applyDevtoolsTheme } from "./theme/tokens";

function Desktop() {
  applyDevtoolsTheme();
  const workspace = createWorkspace();
  const resolvedScheme = computed<"dark" | "light">(() => {
    const preference = workspace.theme();
    if (preference === "dark" || preference === "light") return preference;
    return platformSettings().colorScheme;
  });
  effect(() => {
    setColorScheme(resolvedScheme());
  });
  effect(() => {
    const streaming = workspace.live() && !workspace.paused() && !workspace.inspectingSelf();
    setFrameRatePolicy(streaming ? "high" : "adaptive");
  });
  return (
    <Workspace.Provider value={workspace}>
      <Workbench />
    </Workspace.Provider>
  );
}

mount(Desktop);
