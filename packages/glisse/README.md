# `@impasto/glisse`

Native Impasto implementation of the **Liquid Glass Design Spec** (`Duoasa/Liquid-Glass-Design-Spec`) + **Glisse** UI component library, powered by Impasto reactivity, analytical spring physics, SkSL clear optical refraction & dark micro-aurora shaders, 4-layer optical hierarchy (zero glass-on-glass), and full 4-state accessibility fallbacks.

## Usage

Add `@impasto/glisse = { path = "<path-to>/packages/glisse" }` (or `{ git = "<repo-url>", tag = "<tag>" }`) under `[dependencies]` in `app.toml`, then import any component directly in TSX:

```tsx
import {
  Button,
  FloatingAuroraShell,
  Glass,
  GlassBadge,
  GlassGroup,
  InsetCard,
  LiquidIslandShell,
  StatusPill,
} from "@impasto/glisse";
```

## Components

- **Optical Surfaces & Shells**: `Glass` (`clear` / `regular`, parametric dark `feather`, `separatesTint`), `GlassGroup` (`GlassEffectContainer`), `AuroraBackdrop`, `FloatingAuroraShell`, `LiquidIslandShell`, `GlisseProvider`, `useGlisseTheme`, `GlassText`
- **Reading & Grouping**: `InsetCard`, `HairlineDivider`, `UnderlinedFooterStrip`, `DisclosureCard`
- **Status & Badges**: `StatusPill`, `GlassBadge`
- **Buttons & Indicators**: `Button` (`glass` / `primary` / `secondary` / `filled` / `native`), `Spinner`, `Progress`
- **Form Controls**: `Checkbox`, `RadioGroup`, `Switch`, `Slider`, `Stepper`, `Input` (monospace code + feedback), `SearchField`, `Select`, `Combobox`, `VisualChoiceTiles`
- **Navigation & Toolbars**: `SegmentedControl`, `TabBar`, `Toolbar`, `ToolbarTitle`
- **Menus & Overlays**: `Menu`, `ContextMenu`, `Dialog`, `Modal` (`ModalHeader`, `ModalTitle`, `ModalAction`, `ModalClose`, `ModalBody`, `ModalFooter`), `Sheet`, `ScrollArea`
- **Sidebar System**: `SidebarProvider`, `useSidebar`, `Sidebar`, `SidebarTrigger`, `SidebarInset`, `SidebarHeader`, `SidebarFooter`, `SidebarContent`, `SidebarSeparator`, `SidebarGroup`, `SidebarGroupLabel`, `SidebarGroupAction`, `SidebarGroupContent`, `SidebarMenu`, `SidebarMenuItem`, `SidebarMenuButton`, `SidebarMenuAction`, `SidebarMenuBadge`, `SidebarMenuSub`, `SidebarMenuSubItem`, `SidebarMenuSubButton`
