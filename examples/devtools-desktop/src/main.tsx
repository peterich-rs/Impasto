import { computed, effect, mount, platformSettings, setColorScheme } from "impasto";
import { Workbench } from "./shell/Workbench";
import { createWorkspace, Workspace } from "./state/workspace";
import { applyDevtoolsTheme } from "./theme/tokens";

function Desktop() {
  applyDevtoolsTheme();
  const workspace = createWorkspace();
  const resolvedScheme = computed<"dark" | "light">(() => {
    const preference = workspace.theme();
    if (preference === "dark" || preference === "light") return preference;
    return platformSettings().brightness;
  });
  effect(() => {
    setColorScheme(resolvedScheme());
  });
  return (
    <Workspace.Provider value={workspace}>
      <Workbench />
    </Workspace.Provider>
  );
}

mount(Desktop);
