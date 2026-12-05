import { computed, mount, platformSettings } from "impasto";
import { Workbench } from "./shell/Workbench";
import { createWorkspace, Workspace } from "./state/workspace";
import { palette, Tokens } from "./theme/tokens";

function Desktop() {
  const workspace = createWorkspace();
  const tokens = computed(() => {
    const theme = workspace.theme();
    return palette(theme === "system" ? platformSettings().colorScheme : theme);
  });
  return <Workspace.Provider value={workspace}>
    <Tokens.Provider value={tokens}><Workbench /></Tokens.Provider>
  </Workspace.Provider>;
}

mount(Desktop);
