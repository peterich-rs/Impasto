import {
  Canvas,
  platformSettings,
  setColorScheme,
  signal,
  Text,
  View,
  type Child,
} from "impasto";
import {
  ACCENT_TOKENS,
  Button,
  Checkbox,
  Combobox,
  ContextMenu,
  DARK_BORDER_TOKENS,
  DARK_INK_TOKENS,
  Dialog,
  DisclosureCard,
  FloatingAuroraShell,
  Glass,
  GlassBadge,
  GlassGroup,
  GlassText,
  GlisseProvider,
  HairlineDivider,
  Input,
  InsetCard,
  LiquidIslandShell,
  Menu,
  Modal,
  PlusIcon,
  Progress,
  RADIUS,
  RadioGroup,
  SPACE,
  ScrollArea,
  SearchField,
  SegmentedControl,
  Select,
  Sheet,
  Sidebar,
  SidebarContent,
  SidebarFooter,
  SidebarGroup,
  SidebarGroupAction,
  SidebarGroupContent,
  SidebarGroupLabel,
  SidebarHeader,
  SidebarInset,
  SidebarMenu,
  SidebarMenuAction,
  SidebarMenuBadge,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarMenuSub,
  SidebarMenuSubButton,
  SidebarMenuSubItem,
  SidebarProvider,
  SidebarSeparator,
  SidebarTrigger,
  Slider,
  Spinner,
  StatusPill,
  Stepper,
  Switch,
  TYPOGRAPHY,
  TabBar,
  Toolbar,
  ToolbarTitle,
  UnderlinedFooterStrip,
  VisualChoiceTiles,
  type GlassMaterialTier,
  type IslandMode,
  type SheetSnapPoint,
  useGlisseTheme,
  useSidebar,
} from "@impasto/glisse";
import { WallpaperBackdrop, type WallpaperId } from "./wallpapers";

type SectionId = "all" | "glass" | "navigation" | "controls" | "inputs" | "overlays";

function DotIcon(props: { color: string; size?: number }) {
  const s = () => props.size ?? 12;
  return (
    <Canvas
      pointerEvents="none"
      style={{ width: s(), height: s() }}
      draw={(ctx, bounds) => {
        ctx.clearRect(0, 0, bounds.width, bounds.height);
        ctx.fillStyle = props.color;
        ctx.beginPath();
        ctx.arc(bounds.width * 0.5, bounds.height * 0.5, bounds.width * 0.34, 0, Math.PI * 2);
        ctx.fill();
      }}
    />
  );
}

/**
 * Non-glass matte reading container (`InsetCard`) replacing heavy nested glass slabs
 * (`liquid-glass.md §1`: Zero Glass-on-Glass).
 */
function SectionCard(props: { title: string; subtitle?: string; badge?: Child; children?: Child }) {
  const { scheme, tokens } = useGlisseTheme();
  return (
    <InsetCard
      style={{
        padding: SPACE[5],
        gap: SPACE[3],
        backgroundColor:
          scheme() === "dark" ? "rgba(255, 255, 255, 0.02)" : "rgba(255, 255, 255, 0.72)",
        borderColor: scheme() === "dark" ? "rgba(255, 255, 255, 0.08)" : "rgba(0, 0, 0, 0.08)",
      }}
    >
      <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: SPACE[3] }}>
        <View style={{ flex: 1, minWidth: 0, gap: 4 }}>
          <Text
            style={{
              fontSize: 16,
              fontWeight: "600",
              color: scheme() === "dark" ? DARK_INK_TOKENS.primary : tokens().foreground,
            }}
          >
            {props.title}
          </Text>
          <If when={props.subtitle != null}>
            <Text
              style={{
                fontSize: TYPOGRAPHY.bodySm.fontSize,
                lineHeight: TYPOGRAPHY.bodySm.lineHeight,
                color: scheme() === "dark" ? DARK_INK_TOKENS.secondary : tokens().muted,
              }}
            >
              {props.subtitle}
            </Text>
          </If>
        </View>
        <If when={props.badge != null}>{props.badge}</If>
      </View>
      <HairlineDivider inset={0} />
      {props.children}
    </InsetCard>
  );
}

function SidebarStatusBadge() {
  const sb = useSidebar();
  const { tokens } = useGlisseTheme();
  return (
    <Text style={{ fontSize: TYPOGRAPHY.caption.fontSize, color: tokens().muted }}>
      {sb.isMobile ? "Drawer" : sb.state === "expanded" ? "Expanded" : "Rail"}
    </Text>
  );
}

export function GlisseShowcaseApp() {
  const activeSection = signal<SectionId>("all");
  const wallpaper = signal<WallpaperId>("studio");
  const themeOverride = signal<"light" | "dark">("dark");
  const tierOverride = signal<GlassMaterialTier>("liquid");
  const highContrastOverride = signal(false);
  const reduceMotionOverride = signal(false);
  const searchQuery = signal("");

  // Dynamic Island & Feathered Gradient live playground state
  const islandChoice = signal<"notch" | "pill" | "auto">("notch");
  const islandExpanded = signal(false);
  const featherDegree = signal(45); // 20..80 -> 0.20..0.80
  const featherFloor = signal(18); // 0..55 -> 0.00..0.55
  const featherStart = signal(100); // 0..100 -> 0.00..1.00
  const cardHovered = signal(false);

  // Interactive component states
  const btnClicks = signal(0);
  const loadingBtn = signal(false);
  const wifi = signal(true);
  const bluetooth = signal(false);
  const brightness = signal(68);
  const agree = signal(true);
  const mixed = signal(true);
  const radioChoice = signal("spatial");
  const stepperVal = signal(4);
  const inputVal = signal("Liquid Glass");
  const codeVal = signal("QV-8K4P-2M9X-7R3V");
  const selectVal = signal("tahoe");
  const comboVal = signal<string | null>("sf-pro");
  const segVal = signal("day");
  const tabTextVal = signal("photos");
  const tabIconVal = signal("music");
  const lastAction = signal("Ready");

  const dialogOpen = signal(false);
  const alertOpen = signal(false);
  const modalOpen = signal(false);
  const paywallOpen = signal(false);
  const sheetOpen = signal(false);
  const sheetFullWidth = signal(false);
  const sheetSnap = signal<SheetSnapPoint | null>(0.45);
  const folderCount = signal(3);
  const inviteTier = signal("annual");

  const toggleScheme = () => {
    const next = themeOverride() === "dark" ? "light" : "dark";
    themeOverride.set(next);
    setColorScheme(next);
  };

  const isDark = () => themeOverride() === "dark" || platformSettings().colorScheme === "dark";
  const resolvedIslandMode = (): IslandMode => {
    const c = islandChoice();
    if (c === "auto") return "pill";
    return c;
  };

  const codeFeedback = () => {
    const clean = codeVal().trim();
    if (!clean) return { tone: "neutral" as const, message: "Enter your 16-character license or invite key." };
    if (/^QV-[A-Z0-9]{4}-[A-Z0-9]{4}-[A-Z0-9]{4}$/i.test(clean)) {
      return { tone: "emerald" as const, message: "Valid format — ready to activate." };
    }
    if (clean.length < 12) {
      return { tone: "amber" as const, message: "Checking key length (QV-XXXX-XXXX-XXXX)..." };
    }
    return { tone: "coral" as const, message: "Invalid key pattern. Expected QV-XXXX-XXXX-XXXX." };
  };

  const showSection = (id: Exclude<SectionId, "all">) => {
    const q = searchQuery().trim().toLowerCase();
    const cur = activeSection();
    if (cur !== "all" && cur !== id) return false;
    if (!q) return true;
    const keywords: Record<Exclude<SectionId, "all">, string> = {
      glass: "glass island feather notch pill button primary secondary badge pill disclosure aurora",
      navigation: "tabbar segmented control toolbar navigation",
      controls: "switch slider checkbox radiogroup stepper progress spinner",
      inputs: "input searchfield select combobox field code monospace picker",
      overlays: "menu contextmenu dialog modal sheet scrollarea aurora paywall overlay",
    };
    return keywords[id].includes(q) || id.includes(q);
  };

  const sidebarItems: readonly { id: SectionId; label: string; badge?: string }[] = [
    { id: "all", label: "All Components", badge: "28" },
    { id: "glass", label: "Glass & Island" },
    { id: "navigation", label: "Navigation & Bars" },
    { id: "controls", label: "Controls & Feedback" },
    { id: "inputs", label: "Inputs & Codes" },
    { id: "overlays", label: "Aurora & Overlays" },
  ];

  return (
    <GlisseProvider
      theme={themeOverride()}
      glassColorScheme={themeOverride()}
      materialTier={tierOverride()}
      reduceTransparency={tierOverride() === "solid"}
      highContrast={highContrastOverride()}
      reduceMotion={reduceMotionOverride()}
      cornerShape="squircle"
    >
      <GlisseShell
        activeSection={activeSection}
        wallpaper={wallpaper}
        isDark={isDark}
        toggleScheme={toggleScheme}
        tierOverride={tierOverride}
        highContrastOverride={highContrastOverride}
        reduceMotionOverride={reduceMotionOverride}
        searchQuery={searchQuery}
        sidebarItems={sidebarItems}
        folderCount={folderCount}
        lastAction={lastAction}
        showSection={showSection}
        islandChoice={islandChoice}
        resolvedIslandMode={resolvedIslandMode}
        islandExpanded={islandExpanded}
        featherDegree={featherDegree}
        featherFloor={featherFloor}
        featherStart={featherStart}
        cardHovered={cardHovered}
        btnClicks={btnClicks}
        loadingBtn={loadingBtn}
        wifi={wifi}
        bluetooth={bluetooth}
        brightness={brightness}
        agree={agree}
        mixed={mixed}
        radioChoice={radioChoice}
        stepperVal={stepperVal}
        inputVal={inputVal}
        codeVal={codeVal}
        codeFeedback={codeFeedback}
        selectVal={selectVal}
        comboVal={comboVal}
        segVal={segVal}
        tabTextVal={tabTextVal}
        tabIconVal={tabIconVal}
        dialogOpen={dialogOpen}
        alertOpen={alertOpen}
        modalOpen={modalOpen}
        paywallOpen={paywallOpen}
        inviteTier={inviteTier}
        sheetOpen={sheetOpen}
        sheetFullWidth={sheetFullWidth}
        sheetSnap={sheetSnap}
      />
    </GlisseProvider>
  );
}

function GlisseShell(props: {
  activeSection: ReturnType<typeof signal<SectionId>>;
  wallpaper: ReturnType<typeof signal<WallpaperId>>;
  isDark: () => boolean;
  toggleScheme: () => void;
  tierOverride: ReturnType<typeof signal<GlassMaterialTier>>;
  highContrastOverride: ReturnType<typeof signal<boolean>>;
  reduceMotionOverride: ReturnType<typeof signal<boolean>>;
  searchQuery: ReturnType<typeof signal<string>>;
  sidebarItems: readonly { id: SectionId; label: string; badge?: string }[];
  folderCount: ReturnType<typeof signal<number>>;
  lastAction: ReturnType<typeof signal<string>>;
  showSection: (id: Exclude<SectionId, "all">) => boolean;
  islandChoice: ReturnType<typeof signal<"notch" | "pill" | "auto">>;
  resolvedIslandMode: () => IslandMode;
  islandExpanded: ReturnType<typeof signal<boolean>>;
  featherDegree: ReturnType<typeof signal<number>>;
  featherFloor: ReturnType<typeof signal<number>>;
  featherStart: ReturnType<typeof signal<number>>;
  cardHovered: ReturnType<typeof signal<boolean>>;
  btnClicks: ReturnType<typeof signal<number>>;
  loadingBtn: ReturnType<typeof signal<boolean>>;
  wifi: ReturnType<typeof signal<boolean>>;
  bluetooth: ReturnType<typeof signal<boolean>>;
  brightness: ReturnType<typeof signal<number>>;
  agree: ReturnType<typeof signal<boolean>>;
  mixed: ReturnType<typeof signal<boolean>>;
  radioChoice: ReturnType<typeof signal<string>>;
  stepperVal: ReturnType<typeof signal<number>>;
  inputVal: ReturnType<typeof signal<string>>;
  codeVal: ReturnType<typeof signal<string>>;
  codeFeedback: () => { tone: "emerald" | "amber" | "coral" | "neutral"; message: string };
  selectVal: ReturnType<typeof signal<string>>;
  comboVal: ReturnType<typeof signal<string | null>>;
  segVal: ReturnType<typeof signal<string>>;
  tabTextVal: ReturnType<typeof signal<string>>;
  tabIconVal: ReturnType<typeof signal<string>>;
  dialogOpen: ReturnType<typeof signal<boolean>>;
  alertOpen: ReturnType<typeof signal<boolean>>;
  modalOpen: ReturnType<typeof signal<boolean>>;
  paywallOpen: ReturnType<typeof signal<boolean>>;
  inviteTier: ReturnType<typeof signal<string>>;
  sheetOpen: ReturnType<typeof signal<boolean>>;
  sheetFullWidth: ReturnType<typeof signal<boolean>>;
  sheetSnap: ReturnType<typeof signal<SheetSnapPoint | null>>;
}) {
  const { tokens, reduceMotion, scheme } = useGlisseTheme();

  return (
    <View style={{ flex: 1, position: "relative" }}>
      <WallpaperBackdrop
        wallpaper={props.wallpaper()}
        dark={props.isDark()}
        reduceMotion={reduceMotion()}
      />

      <SidebarProvider defaultOpen breakpoint={768}>
        <Sidebar
          width={208}
          collapsible="icon"
          value={props.activeSection()}
          onValueChange={(v) => props.activeSection.set(v as SectionId)}
        >
          <SidebarHeader>
            <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
              <Text style={{ fontSize: 15, fontWeight: "700", color: tokens().foreground }}>
                Glisse
              </Text>
              <SidebarStatusBadge />
            </View>
          </SidebarHeader>

          <SidebarContent>
            <SidebarGroup>
              <SidebarGroupLabel>Liquid Glass</SidebarGroupLabel>
              <SidebarGroupContent>
                <SidebarMenu>
                  <Each of={props.sidebarItems} key={(item) => item.id}>
                    {(item) => (
                      <SidebarMenuItem>
                        <SidebarMenuButton
                          value={item().id}
                          tooltip={item().label}
                          onClick={() => props.activeSection.set(item().id)}
                        >
                          <DotIcon
                            color={
                              props.activeSection() === item().id ? ACCENT_TOKENS.blue : tokens().muted
                            }
                            size={12}
                          />
                          <Text
                            style={{
                              fontSize: TYPOGRAPHY.body.fontSize,
                              fontWeight: props.activeSection() === item().id ? "600" : "400",
                              color: tokens().foreground,
                              numberOfLines: 1,
                              textOverflow: "ellipsis",
                            }}
                          >
                            {item().label}
                          </Text>
                        </SidebarMenuButton>
                        <If when={item().badge != null}>
                          <SidebarMenuBadge>{item().badge}</SidebarMenuBadge>
                        </If>
                      </SidebarMenuItem>
                    )}
                  </Each>
                </SidebarMenu>
              </SidebarGroupContent>
            </SidebarGroup>

            <SidebarSeparator />

            <SidebarGroup collapsible defaultOpen>
              <SidebarGroupLabel>Collections</SidebarGroupLabel>
              <SidebarGroupAction
                accessibilityLabel="Add Collection"
                onClick={() => props.folderCount.update((n) => n + 1)}
              >
                <Text style={{ fontSize: 14, color: tokens().muted }}>+</Text>
              </SidebarGroupAction>
              <SidebarGroupContent>
                <SidebarMenu>
                  <SidebarMenuItem collapsible defaultOpen>
                    <SidebarMenuButton value="library" tooltip="Library">
                      <DotIcon color={ACCENT_TOKENS.emerald} size={12} />
                      <Text style={{ fontSize: TYPOGRAPHY.body.fontSize, color: tokens().foreground }}>
                        Library ({props.folderCount()})
                      </Text>
                    </SidebarMenuButton>
                    <SidebarMenuAction
                      showOnHover
                      accessibilityLabel="Library Menu"
                      onClick={() => props.lastAction.set("Library action")}
                    >
                      <Text style={{ fontSize: 12, color: tokens().muted }}>...</Text>
                    </SidebarMenuAction>
                    <SidebarMenuSub>
                      <SidebarMenuSubItem>
                        <SidebarMenuSubButton
                          value="favourites"
                          onClick={() => props.lastAction.set("Favourites selected")}
                        >
                          <Text style={{ fontSize: 12, color: tokens().foreground }}>
                            Favourites
                          </Text>
                        </SidebarMenuSubButton>
                      </SidebarMenuSubItem>
                    </SidebarMenuSub>
                  </SidebarMenuItem>
                </SidebarMenu>
              </SidebarGroupContent>
            </SidebarGroup>
          </SidebarContent>

          <SidebarFooter>
            {/* Spec surfaces.md §4: concentric 14pt native glass license card in sidebar footer */}
            <Glass
              variant="regular"
              interactive
              borderRadius={RADIUS.lg}
              separatesTint
              tint={scheme() === "dark" ? "rgba(255, 255, 255, 0.06)" : "rgba(255, 255, 255, 0.45)"}
              onClick={() => props.paywallOpen.set(true)}
              style={{ paddingHorizontal: 12, paddingVertical: 10, gap: 2 }}
            >
              <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                <Text
                  style={{
                    fontSize: TYPOGRAPHY.caption.fontSize,
                    fontWeight: "600",
                    color: tokens().foreground,
                    numberOfLines: 1,
                  }}
                >
                  Pro · Trial 14d
                </Text>
                <View style={{ width: 6, height: 6, borderRadius: 3, backgroundColor: ACCENT_TOKENS.amber }} />
              </View>
              <Text
                style={{
                  fontSize: TYPOGRAPHY.micro.fontSize,
                  color: tokens().muted,
                  numberOfLines: 1,
                }}
              >
                Status: {props.lastAction()}
              </Text>
            </Glass>
          </SidebarFooter>
        </Sidebar>

        <SidebarInset>
          <View style={{ flex: 1, paddingHorizontal: SPACE[4], paddingTop: SPACE[2], gap: SPACE[3], minHeight: 0 }}>
            {/* Floating Clear Glass Toolbar (No heavy outer frosted box) */}
            <Toolbar
              items={[
                <SidebarTrigger />,
                <ToolbarTitle
                  title="Glisse Liquid Glass"
                  subtitle="Clear Optics · Dark Micro-Aurora · 4-State Fallbacks"
                />,
                "spacer",
                <SegmentedControl
                  size="sm"
                  value={props.wallpaper()}
                  onValueChange={(v) => props.wallpaper.set(v as WallpaperId)}
                  items={[
                    { value: "studio", label: "Studio" },
                    { value: "blades", label: "Blades" },
                    { value: "aurora", label: "Aurora" },
                    { value: "sonoma", label: "Sonoma" },
                  ]}
                />,
                <SearchField
                  size="sm"
                  accessibilityLabel="Filter Components"
                  value={props.searchQuery()}
                  onValueChange={(v) => props.searchQuery.set(v)}
                  style={{ width: 168 }}
                />,
                [
                  {
                    label: props.isDark() ? "Light" : "Dark",
                    onSelect: props.toggleScheme,
                  },
                ],
              ]}
            />

            <ScrollArea bar={8} foot={16} style={{ flex: 1, minHeight: 0 }}>
              <View style={{ gap: SPACE[4], paddingBottom: SPACE[8] }}>
                {/* 1. Live Optical Refraction, Dynamic Island & 4-State Accessibility */}
                <If when={props.showSection("glass")}>
                  <InsetCard
                    radius={RADIUS["2xl"]}
                    style={{
                      overflow: "hidden",
                      padding: 0,
                      backgroundColor:
                        scheme() === "dark"
                          ? "rgba(255, 255, 255, 0.02)"
                          : "rgba(255, 255, 255, 0.72)",
                      borderColor:
                        scheme() === "dark" ? "rgba(255, 255, 255, 0.09)" : "rgba(0, 0, 0, 0.08)",
                    }}
                  >
                    {/* Un-dimmed sculpted 3D cyan blades wallpaper preview (0kzh/glisse + liquid-glass.md) */}
                    <View
                      style={{
                        height: 296,
                        position: "relative",
                        overflow: "hidden",
                        paddingTop: 0,
                        paddingHorizontal: SPACE[4],
                        paddingBottom: SPACE[4],
                        justifyContent: "space-between",
                      }}
                    >
                      <WallpaperBackdrop
                        wallpaper="blades"
                        dark={false}
                        reduceMotion={reduceMotion()}
                      />

                      {/* Top center: Real LiquidIslandShell with Notch <-> Pill adhesion bridge */}
                      <View style={{ alignItems: "center", width: "100%" }}>
                        <LiquidIslandShell
                          mode={props.resolvedIslandMode()}
                          expanded={props.islandExpanded()}
                          collapsedWidth={248}
                          collapsedHeight={34}
                          expandedWidth={392}
                          expandedHeight={148}
                          feather={{
                            degree: props.featherDegree() / 100,
                            floorOpacity: props.featherFloor() / 100,
                            startOpacity: props.featherStart() / 100,
                          }}
                        >
                          <View
                            style={{
                              flex: 1,
                              paddingHorizontal: 14,
                              paddingVertical: 8,
                              justifyContent: "space-between",
                            }}
                          >
                            <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                              <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
                                <View
                                  style={{
                                    width: 18,
                                    height: 18,
                                    borderRadius: 9,
                                    backgroundColor: ACCENT_TOKENS.blue,
                                    alignItems: "center",
                                    justifyContent: "center",
                                  }}
                                >
                                  <View style={{ width: 7, height: 7, borderRadius: 3.5, backgroundColor: "#ffffff" }} />
                                </View>
                                <GlassText style={{ fontSize: 12, fontWeight: "600", color: DARK_INK_TOKENS.primary }}>
                                  Impasto Build
                                </GlassText>
                              </View>
                              <Text style={{ fontSize: 11, fontWeight: "600", color: ACCENT_TOKENS.emerald }}>
                                78%
                              </Text>
                            </View>

                            <If when={props.islandExpanded()}>
                              <View style={{ gap: 8 }}>
                                <Text style={{ fontSize: 11.5, color: DARK_INK_TOKENS.secondary }}>
                                  Metal shader pipeline · Zero glass-on-glass refraction verified
                                </Text>
                                <Progress value={78} max={100} />
                                <GlassGroup spacing={8}>
                                  <Button size="sm" variant="primary" onClick={() => props.islandExpanded.set(false)}>
                                    Collapse
                                  </Button>
                                  <Button size="sm" variant="secondary" onClick={() => props.lastAction.set("Island Inspect")}>
                                    Inspect
                                  </Button>
                                </GlassGroup>
                              </View>
                            </If>
                          </View>
                        </LiquidIslandShell>
                      </View>

                      {/* Bottom row inside un-dimmed preview: Pure Clear Glass + Status Pills + Emerald Badge */}
                      <View
                        style={{
                          flexDirection: "row",
                          flexWrap: "wrap",
                          alignItems: "flex-end",
                          justifyContent: "space-between",
                          gap: SPACE[3],
                        }}
                      >
                        <GlassGroup spacing={10} wrap>
                          <Glass
                            interactive
                            borderRadius={22}
                            style={{ paddingHorizontal: 18, paddingVertical: 14, minWidth: 230, gap: 4 }}
                          >
                            <GlassText style={{ fontSize: 15, fontWeight: "600", color: "#FFFFFF" }}>
                              Over a picture
                            </GlassText>
                            <GlassText style={{ fontSize: 12, color: "rgba(255, 255, 255, 0.78)" }}>
                              Clear Optical Glass
                            </GlassText>
                          </Glass>

                          <Glass
                            variant="clear"
                            interactive
                            separatesTint
                            borderRadius={22}
                            tint="rgba(255, 255, 255, 0.12)"
                            onPointerEnter={() => props.cardHovered.set(true)}
                            onPointerLeave={() => props.cardHovered.set(false)}
                            style={{ paddingHorizontal: 18, paddingVertical: 14, minWidth: 224, gap: 6 }}
                          >
                            <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 10 }}>
                              <GlassText style={{ fontSize: 13, fontWeight: "600", color: "#FFFFFF" }}>
                                Separated Dark Glass
                              </GlassText>
                              <GlassBadge
                                label="Primary"
                                tone="emerald"
                                yielded={props.cardHovered()}
                              />
                            </View>
                            <GlassText style={{ fontSize: 11, color: "rgba(255, 255, 255, 0.72)" }}>
                              {props.cardHovered() ? "Drag to reorder card..." : "Hover to test badge yield"}
                            </GlassText>
                          </Glass>
                        </GlassGroup>

                        <GlassGroup spacing={8}>
                          <StatusPill label="Trial · 14d" tone="amber" />
                          <StatusPill label="v2.6.0" tone="blue" />
                          <Button
                            size="sm"
                            variant="secondary"
                            onClick={() => props.islandExpanded.update((v) => !v)}
                          >
                            {props.islandExpanded() ? "Collapse Island" : "Expand Island"}
                          </Button>
                        </GlassGroup>
                      </View>
                    </View>

                    {/* Parametric Controls + 4-State Accessibility Matrix */}
                    <HairlineDivider inset={0} />
                    <View style={{ padding: SPACE[5], gap: SPACE[4] }}>
                      <View style={{ flexDirection: "row", flexWrap: "wrap", gap: SPACE[5] }}>
                        <View style={{ flex: 1, minWidth: 260, gap: SPACE[2] }}>
                          <Text style={{ fontSize: TYPOGRAPHY.body.fontSize, fontWeight: "600", color: tokens().foreground }}>
                            Island Morphology (Notch ↔ Pill Liquid Adhesion)
                          </Text>
                          <VisualChoiceTiles
                            value={props.islandChoice()}
                            onValueChange={(v) => props.islandChoice.set(v as "notch" | "pill" | "auto")}
                            items={[
                              { value: "notch", label: "Notch", preset: "notch" },
                              { value: "pill", label: "Pill", preset: "pill" },
                              { value: "auto", label: "Auto", preset: "auto-shape" },
                            ]}
                          />
                        </View>

                        <View style={{ flex: 1, minWidth: 280, gap: SPACE[2] }}>
                          <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                            <Text style={{ fontSize: TYPOGRAPHY.body.fontSize, fontWeight: "600", color: tokens().foreground }}>
                              Feathered Dark Gradient
                            </Text>
                            <GlassGroup spacing={6}>
                              <Button size="xs" onClick={() => { props.featherDegree.set(80); props.featherFloor.set(18); props.featherStart.set(100); }}>
                                Clear 0.8
                              </Button>
                              <Button size="xs" onClick={() => { props.featherDegree.set(45); props.featherFloor.set(18); props.featherStart.set(100); }}>
                                Default 0.45
                              </Button>
                              <Button size="xs" onClick={() => { props.featherDegree.set(20); props.featherFloor.set(18); props.featherStart.set(100); }}>
                                Dark 0.2
                              </Button>
                            </GlassGroup>
                          </View>
                          <View style={{ gap: 2 }}>
                            <Text style={{ fontSize: TYPOGRAPHY.caption.fontSize, color: tokens().muted }}>
                              Degree: {(props.featherDegree() / 100).toFixed(2)} · Floor Tint: {(props.featherFloor() / 100).toFixed(2)} · Start: {(props.featherStart() / 100).toFixed(2)}
                            </Text>
                            <Slider
                              accessibilityLabel="Feather Degree"
                              value={props.featherDegree()}
                              onValueChange={(v) => props.featherDegree.set(v)}
                              min={20}
                              max={80}
                              step={5}
                            />
                            <Slider
                              accessibilityLabel="Feather Floor Tint"
                              value={props.featherFloor()}
                              onValueChange={(v) => props.featherFloor.set(v)}
                              min={0}
                              max={55}
                              step={5}
                            />
                          </View>
                        </View>
                      </View>

                      <HairlineDivider inset={0} />

                      {/* 4-State Accessibility & Degradation Switcher */}
                      <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", justifyContent: "space-between", gap: SPACE[3] }}>
                        <View style={{ flexDirection: "row", alignItems: "center", gap: SPACE[3] }}>
                          <Text style={{ fontSize: TYPOGRAPHY.body.fontSize, fontWeight: "600", color: tokens().foreground }}>
                            Render Tier
                          </Text>
                          <SegmentedControl
                            size="sm"
                            value={props.tierOverride()}
                            onValueChange={(v) => props.tierOverride.set(v as GlassMaterialTier)}
                            items={[
                              { value: "liquid", label: "Liquid 26+" },
                              { value: "material", label: "Material 14–15" },
                              { value: "solid", label: "Solid" },
                            ]}
                          />
                        </View>
                        <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: SPACE[4] }}>
                          <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
                            <Switch
                              accessibilityLabel="High Contrast"
                              checked={props.highContrastOverride()}
                              onCheckedChange={(v) => props.highContrastOverride.set(v)}
                            />
                            <Text style={{ fontSize: TYPOGRAPHY.body.fontSize, color: tokens().foreground }}>
                              High Contrast
                            </Text>
                          </View>
                          <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
                            <Switch
                              accessibilityLabel="Reduce Motion"
                              checked={props.reduceMotionOverride()}
                              onCheckedChange={(v) => props.reduceMotionOverride.set(v)}
                            />
                            <Text style={{ fontSize: TYPOGRAPHY.body.fontSize, color: tokens().foreground }}>
                              Reduce Motion
                            </Text>
                          </View>
                        </View>
                      </View>
                    </View>
                  </InsetCard>

                  {/* Capsule Glass Buttons directly on the Dot-Grid Canvas (0kzh/glisse reference) */}
                  <View
                    style={{
                      paddingVertical: SPACE[3],
                      paddingHorizontal: SPACE[2],
                      flexDirection: "row",
                      flexWrap: "wrap",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: SPACE[3],
                    }}
                  >
                    <GlassGroup spacing={12} wrap>
                      <Button
                        icon={<PlusIcon size={18} color={tokens().foreground} />}
                        accessibilityLabel="Add"
                        onClick={() => props.btnClicks.update((n) => n + 1)}
                      />
                      <Button
                        icon={<PlusIcon size={16} color={tokens().foreground} />}
                        onClick={() => props.btnClicks.update((n) => n + 1)}
                      >
                        New note
                      </Button>
                      <Button variant="filled" onClick={() => props.btnClicks.update((n) => n + 1)}>
                        {`Continue (${props.btnClicks()})`}
                      </Button>
                      <Button destructive onClick={() => props.lastAction.set("Deleted")}>
                        Delete
                      </Button>
                      <Button
                        variant="filled"
                        tint="#FF9500"
                        onClick={() => props.lastAction.set("Reminder Set")}
                      >
                        Remind me
                      </Button>
                    </GlassGroup>
                    <GlassBadge label="Capsule · 3px Blur" tone="blue" />
                  </View>

                  {/* 1b. Glass Buttons, DisclosureCard & UnderlinedFooterStrip */}
                  <SectionCard
                    title="Glass Buttons, Inset Cards & Disclosure Groups"
                    subtitle="Clear glass CTA hierarchy (Primary white tint 0.92 + #0F0F0F ink, Secondary 0.06, Circular 28×28, GlassGroup spacing 10) inside non-glass InsetCards."
                    badge={<GlassBadge label="Layer 4" tone="blue" />}
                  >
                    <GlassGroup spacing={10} wrap>
                      <Button variant="primary" onClick={() => props.btnClicks.update((n) => n + 1)}>
                        {`Continue (${props.btnClicks()})`}
                      </Button>
                      <Button variant="secondary" onClick={() => props.btnClicks.update((n) => n + 1)}>
                        Activate Key
                      </Button>
                      <Button destructive onClick={() => props.lastAction.set("Deactivated")}>
                        Deactivate
                      </Button>
                      <Button tint={ACCENT_TOKENS.violet} onClick={() => props.btnClicks.update((n) => n + 1)}>
                        Aurora Tint
                      </Button>
                      <Button
                        loading={props.loadingBtn()}
                        onClick={() => props.loadingBtn.set(true)}
                      >
                        {props.loadingBtn() ? "Syncing..." : "Trigger Load"}
                      </Button>
                      <Button
                        size="sm"
                        icon={<DotIcon color={ACCENT_TOKENS.cyan} size={12} />}
                        accessibilityLabel="Circle Icon Button"
                        onClick={() => props.loadingBtn.set(false)}
                      />
                    </GlassGroup>

                    <View style={{ flexDirection: "row", flexWrap: "wrap", gap: SPACE[3] }}>
                      <DisclosureCard
                        title="Release Highlights"
                        subtitle="v2.6.0"
                        accentColor={ACCENT_TOKENS.emerald}
                        style={{ flex: 1, minWidth: 280 }}
                        items={[
                          {
                            title: "True Clear Liquid Glass",
                            description: "Analytical SDFs with curved Fresnel bezel refraction and chromatic dispersion.",
                            dotColor: ACCENT_TOKENS.cyan,
                          },
                          {
                            title: "Four-State Accessibility Matrix",
                            description: "Seamless fallback across macOS 26+, macOS 14–15 materials, Reduce Transparency, and Reduce Motion.",
                            dotColor: ACCENT_TOKENS.emerald,
                          },
                        ]}
                      />

                      <InsetCard style={{ flex: 1, minWidth: 280, justifyContent: "space-between" }}>
                        <View style={{ padding: SPACE[4], gap: 6 }}>
                          <Text style={{ fontSize: TYPOGRAPHY.body.fontSize, fontWeight: "600", color: tokens().foreground }}>
                            Pro Plan Benefits
                          </Text>
                          <Text style={{ fontSize: TYPOGRAPHY.bodySm.fontSize, lineHeight: TYPOGRAPHY.bodySm.lineHeight, color: tokens().muted }}>
                            Single-layer matte reading cards keep text crisp and free from double-refraction haze.
                          </Text>
                        </View>
                        <UnderlinedFooterStrip
                          leftLabel="Redeem Code"
                          onLeftClick={() => props.paywallOpen.set(true)}
                          statusText="2 rewards earned"
                          rightLabel="Copy Invite"
                          onRightClick={() => props.lastAction.set("Invite Copied")}
                        />
                      </InsetCard>
                    </View>
                  </SectionCard>
                </If>

                {/* 2. Navigation & Sliding Lenses */}
                <If when={props.showSection("navigation")}>
                  <SectionCard
                    title="TabBar & SegmentedControl"
                    subtitle="Dark inset segment tracks (rgba(0,0,0,0.28)) with concentric clear Liquid Glass lenses."
                  >
                    <View style={{ gap: SPACE[3] }}>
                      <View style={{ flexDirection: "row", flexWrap: "wrap", gap: SPACE[3], alignItems: "center" }}>
                        <SegmentedControl
                          size="sm"
                          value={props.segVal()}
                          onValueChange={(v) => props.segVal.set(v)}
                          items={[
                            { value: "day", label: "Day" },
                            { value: "week", label: "Week" },
                            { value: "month", label: "Month" },
                          ]}
                        />
                        <SegmentedControl
                          size="lg"
                          value={props.segVal()}
                          onValueChange={(v) => props.segVal.set(v)}
                          items={[
                            { value: "day", label: "Day" },
                            { value: "week", label: "Week" },
                            { value: "month", label: "Month" },
                          ]}
                        />
                      </View>

                      <TabBar
                        value={props.tabTextVal()}
                        onValueChange={(v) => props.tabTextVal.set(v)}
                        items={[
                          { value: "photos", label: "Photos" },
                          { value: "memories", label: "Memories" },
                          { value: "library", label: "Library" },
                          { value: "search", label: "Search" },
                        ]}
                      />

                      <TabBar
                        value={props.tabIconVal()}
                        onValueChange={(v) => props.tabIconVal.set(v)}
                        items={[
                          { value: "music", label: "Listen", icon: <DotIcon color={ACCENT_TOKENS.blue} size={16} /> },
                          { value: "browse", label: "Browse", icon: <DotIcon color={ACCENT_TOKENS.emerald} size={16} /> },
                          { value: "radio", label: "Radio", icon: <DotIcon color={ACCENT_TOKENS.coral} size={16} /> },
                        ]}
                      />
                    </View>
                  </SectionCard>
                </If>

                {/* 3. Controls & Feedback */}
                <If when={props.showSection("controls")}>
                  <SectionCard
                    title="Switch, Slider, Checkbox, RadioGroup, Stepper, Progress & Spinner"
                    subtitle="Luminous pastel semantics (#4CDB90, #5C94FA) and magnifying glass lenses on drag."
                  >
                    <View style={{ flexDirection: "row", flexWrap: "wrap", gap: SPACE[5], alignItems: "center" }}>
                      <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
                        <Switch
                          accessibilityLabel="Wi-Fi"
                          checked={props.wifi()}
                          onCheckedChange={(v) => props.wifi.set(v)}
                        />
                        <Text style={{ fontSize: TYPOGRAPHY.body.fontSize, color: tokens().foreground }}>Wi-Fi</Text>
                      </View>
                      <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
                        <Switch
                          accessibilityLabel="Bluetooth"
                          checked={props.bluetooth()}
                          onCheckedChange={(v) => props.bluetooth.set(v)}
                        />
                        <Text style={{ fontSize: TYPOGRAPHY.body.fontSize, color: tokens().foreground }}>Bluetooth</Text>
                      </View>
                      <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
                        <Checkbox
                          accessibilityLabel="Agree Option"
                          checked={props.agree()}
                          onCheckedChange={(v) => props.agree.set(v)}
                        />
                        <Text style={{ fontSize: TYPOGRAPHY.body.fontSize, color: tokens().foreground }}>Checked</Text>
                      </View>
                      <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
                        <Checkbox
                          accessibilityLabel="Indeterminate Option"
                          indeterminate={props.mixed()}
                          onCheckedChange={() => props.mixed.update((v) => !v)}
                        />
                        <Text style={{ fontSize: TYPOGRAPHY.body.fontSize, color: tokens().foreground }}>Mixed</Text>
                      </View>
                    </View>

                    <View style={{ gap: 6, maxWidth: 380 }}>
                      <Text style={{ fontSize: TYPOGRAPHY.caption.fontSize, color: tokens().muted }}>
                        Brightness: {props.brightness()}%
                      </Text>
                      <Slider
                        accessibilityLabel="Brightness Slider"
                        value={props.brightness()}
                        onValueChange={(v) => props.brightness.set(v)}
                        min={0}
                        max={100}
                        step={5}
                      />
                      <Progress value={props.brightness()} max={100} />
                      <Progress accessibilityLabel="Indeterminate Bar" />
                    </View>

                    <View style={{ flexDirection: "row", flexWrap: "wrap", gap: SPACE[5], alignItems: "center" }}>
                      <RadioGroup
                        orientation="horizontal"
                        value={props.radioChoice()}
                        onValueChange={(v) => props.radioChoice.set(v)}
                        items={[
                          { value: "spatial", label: "Spatial" },
                          { value: "stereo", label: "Stereo" },
                          { value: "mono", label: "Mono" },
                        ]}
                      />
                      <View style={{ flexDirection: "row", alignItems: "center", gap: 10 }}>
                        <Stepper
                          value={props.stepperVal()}
                          onValueChange={(v) => props.stepperVal.set(v)}
                          min={0}
                          max={12}
                        />
                        <Text style={{ fontSize: 14, fontWeight: "600", color: tokens().foreground }}>
                          {props.stepperVal()}
                        </Text>
                      </View>
                      <View style={{ flexDirection: "row", alignItems: "center", gap: 12 }}>
                        <Spinner size="sm" />
                        <Spinner size="md" />
                        <Spinner size="lg" />
                      </View>
                    </View>
                  </SectionCard>
                </If>

                {/* 4. Inputs, Monospace Code Field & Pickers */}
                <If when={props.showSection("inputs")}>
                  <SectionCard
                    title="Inputs, Code Field, Select & Combobox"
                    subtitle="44pt inset fields (rgba(0,0,0,0.36)) with 1pt focus ring, monospaced code validation, and glass pickers."
                  >
                    <View style={{ flexDirection: "row", flexWrap: "wrap", gap: SPACE[4], alignItems: "flex-start" }}>
                      <Input
                        accessibilityLabel="Title Input"
                        value={props.inputVal()}
                        onValueChange={(v) => props.inputVal.set(v)}
                        clearable
                        trailing={<Text style={{ fontSize: 11, color: tokens().muted }}>⌘K</Text>}
                        style={{ width: 240 }}
                      />
                      <Input
                        accessibilityLabel="License Key Input"
                        monospace
                        value={props.codeVal()}
                        onValueChange={(v) => props.codeVal.set(v)}
                        placeholder="QV-XXXX-XXXX-XXXX"
                        feedback={props.codeFeedback()}
                        clearable
                        style={{ width: 290 }}
                      />
                      <Select
                        accessibilityLabel="Release Select"
                        value={props.selectVal()}
                        onValueChange={(v) => props.selectVal.set(v)}
                        items={[
                          { value: "tahoe", label: "macOS Tahoe" },
                          { value: "sequoia", label: "macOS Sequoia" },
                          { value: "sonoma", label: "macOS Sonoma" },
                        ]}
                      />
                      <Combobox
                        accessibilityLabel="Font Combobox"
                        value={props.comboVal()}
                        onValueChange={(v) => props.comboVal.set(v)}
                        items={[
                          { value: "sf-pro", label: "SF Pro" },
                          { value: "sf-mono", label: "SF Mono" },
                          { value: "new-york", label: "New York" },
                          { value: "inter", label: "Inter" },
                        ]}
                        style={{ width: 230 }}
                      />
                    </View>
                  </SectionCard>
                </If>

                {/* 5. Floating Aurora Shell & Overlays */}
                <If when={props.showSection("overlays")}>
                  <SectionCard
                    title="Floating Aurora Shell, Menus & Overlays"
                    subtitle="Canonical dark micro-aurora shell (radius.2xl = 22pt, 0.75pt top-lit border), popovers, dialogs, paywall modal, and sheets."
                  >
                    <GlassGroup spacing={10} wrap>
                      <Menu
                        aria-label="More Menu"
                        items={[
                          { label: "New Folder", onSelect: () => props.lastAction.set("New Folder") },
                          { label: "Share...", onSelect: () => props.lastAction.set("Share") },
                          "separator",
                          {
                            label: "Remove",
                            destructive: true,
                            onSelect: () => props.lastAction.set("Removed"),
                          },
                        ]}
                      />

                      <ContextMenu
                        aria-label="Sample Context Menu"
                        items={[
                          { label: "Inspect Glass", onSelect: () => props.lastAction.set("Inspect") },
                          { label: "Copy Style", onSelect: () => props.lastAction.set("Copied") },
                          "separator",
                          { label: "Reset", destructive: true, onSelect: () => props.lastAction.set("Reset") },
                        ]}
                      >
                        <Glass
                          variant="clear"
                          interactive
                          borderRadius={RADIUS.lg}
                          style={{ height: 44, paddingHorizontal: 16, justifyContent: "center" }}
                        >
                          <GlassText style={{ fontSize: 13, fontWeight: "500", color: tokens().foreground }}>
                            Right-click or Hold for ContextMenu
                          </GlassText>
                        </Glass>
                      </ContextMenu>

                      <Button onClick={() => props.dialogOpen.set(true)}>Open Dialog</Button>
                      <Button onClick={() => props.alertOpen.set(true)}>3-Action Alert</Button>
                      <Button variant="primary" onClick={() => props.modalOpen.set(true)}>
                        Open Modal
                      </Button>
                      <Button onClick={() => props.paywallOpen.set(true)}>Paywall Shell</Button>
                      <Button onClick={() => props.sheetOpen.set(true)}>Open Sheet</Button>
                    </GlassGroup>

                    {/* Inline FloatingAuroraShell Preview matching Spec components.md §8 & surfaces.md §2 */}
                    <View style={{ flexDirection: "row", flexWrap: "wrap", gap: SPACE[4] }}>
                      <FloatingAuroraShell
                        preset="brandBlue"
                        brand="Glisse Pro"
                        icon={<DotIcon color={ACCENT_TOKENS.cyan} size={14} />}
                        status={<StatusPill label="Trial · 14d" tone="amber" />}
                        closeLabel="Close Preview"
                        onClose={() => props.lastAction.set("Shell Closed")}
                        style={{ flex: 1, minWidth: 320 }}
                      >
                        <View style={{ paddingHorizontal: SPACE[4], paddingBottom: SPACE[4], gap: SPACE[3] }}>
                          <View style={{ gap: 2 }}>
                            <Text style={{ fontSize: TYPOGRAPHY.titleHero.fontSize, fontWeight: "600", color: DARK_INK_TOKENS.primary }}>
                              Unlock Full Optics
                            </Text>
                            <Text style={{ fontSize: TYPOGRAPHY.bodySm.fontSize, color: DARK_INK_TOKENS.secondary }}>
                              4-layer optical glass hierarchy with zero frosted haze.
                            </Text>
                          </View>

                          <InsetCard>
                            <View style={{ padding: SPACE[4], gap: 8 }}>
                              <View style={{ flexDirection: "row", alignItems: "baseline", gap: 4 }}>
                                <Text style={{ fontSize: 22, fontWeight: "500", color: DARK_INK_TOKENS.secondary }}>$</Text>
                                <Text style={{ fontSize: TYPOGRAPHY.priceHero.fontSize, fontWeight: "600", color: DARK_INK_TOKENS.primary }}>
                                  {props.inviteTier() === "annual" ? "18" : "29"}
                                </Text>
                                <Text style={{ fontSize: TYPOGRAPHY.bodySm.fontSize, color: DARK_INK_TOKENS.secondary }}>
                                  {props.inviteTier() === "annual" ? "/ year" : "lifetime"}
                                </Text>
                              </View>
                              <SegmentedControl
                                size="sm"
                                value={props.inviteTier()}
                                onValueChange={(v) => props.inviteTier.set(v)}
                                items={[
                                  { value: "annual", label: "Annual" },
                                  { value: "lifetime", label: "Lifetime" },
                                ]}
                              />
                            </View>
                            <UnderlinedFooterStrip
                              leftLabel="Redeem Key"
                              onLeftClick={() => props.lastAction.set("Redeem")}
                              statusText="macOS 26+ Native"
                              rightLabel="Restore"
                              onRightClick={() => props.lastAction.set("Restore")}
                            />
                          </InsetCard>

                          <GlassGroup spacing={10}>
                            <Button
                              variant="secondary"
                              style={{ flex: 1 }}
                              onClick={() => props.lastAction.set("Enter Key")}
                            >
                              Enter Key
                            </Button>
                            <Button
                              variant="primary"
                              style={{ flex: 1 }}
                              onClick={() => props.lastAction.set("Purchased")}
                            >
                              Purchase Now
                            </Button>
                          </GlassGroup>
                        </View>
                      </FloatingAuroraShell>

                      <FloatingAuroraShell
                        preset="activeEmerald"
                        brand="License Active"
                        icon={<DotIcon color={ACCENT_TOKENS.emerald} size={14} />}
                        status={<StatusPill label="Activated" tone="emerald" />}
                        style={{ flex: 1, minWidth: 280 }}
                      >
                        <View style={{ paddingHorizontal: SPACE[4], paddingBottom: SPACE[4], gap: SPACE[3] }}>
                          <Text style={{ fontSize: TYPOGRAPHY.titleSm.fontSize, fontWeight: "600", color: DARK_INK_TOKENS.primary }}>
                            Ready for macOS Tahoe
                          </Text>
                          <InsetCard style={{ padding: SPACE[4], gap: 6 }}>
                            <Text style={{ fontSize: TYPOGRAPHY.body.fontSize, fontWeight: "600", color: DARK_INK_TOKENS.primary }}>
                              QV-8K4P-2M9X-7R3V
                            </Text>
                            <Text style={{ fontSize: TYPOGRAPHY.bodySm.fontSize, color: ACCENT_TOKENS.emerald }}>
                              Active on this Mac · Lifetime updates
                            </Text>
                          </InsetCard>
                          <Button variant="primary" onClick={() => props.paywallOpen.set(true)}>
                            Manage License
                          </Button>
                        </View>
                      </FloatingAuroraShell>
                    </View>
                  </SectionCard>
                </If>
              </View>
            </ScrollArea>
          </View>
        </SidebarInset>
      </SidebarProvider>

      {/* Dialogs, Modals & Sheet */}
      <Dialog
        open={props.dialogOpen()}
        onOpenChange={(v) => props.dialogOpen.set(v)}
        title="Liquid Glass Alert"
        description="Floating micro-aurora alert card with clear Layer-4 buttons."
        actions={[
          <Button variant="secondary" onClick={() => props.dialogOpen.set(false)}>
            Cancel
          </Button>,
          <Button
            variant="primary"
            onClick={() => {
              props.lastAction.set("Dialog Confirmed");
              props.dialogOpen.set(false);
            }}
          >
            Confirm
          </Button>,
        ]}
      />

      <Dialog
        open={props.alertOpen()}
        onOpenChange={(v) => props.alertOpen.set(v)}
        dismissible={false}
        preset="warningAmber"
        title="Save Changes?"
        description="Three actions stack vertically like macOS alerts."
        actions={[
          <Button variant="primary" onClick={() => props.alertOpen.set(false)}>
            Save
          </Button>,
          <Button destructive onClick={() => props.alertOpen.set(false)}>
            Don't Save
          </Button>,
          <Button variant="secondary" onClick={() => props.alertOpen.set(false)}>
            Cancel
          </Button>,
        ]}
      />

      <Modal
        open={props.modalOpen()}
        onOpenChange={(v) => props.modalOpen.set(v)}
        size="sm"
      >
        <Modal.Header>
          <Modal.Close />
          <Modal.Title>Glass Settings</Modal.Title>
          <Modal.Action>
            <Button variant="primary" onClick={() => props.modalOpen.set(false)}>
              Done
            </Button>
          </Modal.Action>
        </Modal.Header>
        <Modal.Body>
          <Text style={{ fontSize: 13, color: tokens().muted }}>
            Controls inside Modal automatically inherit size="sm" (28px).
          </Text>
          <Input placeholder="Surface label" clearable />
          <Select
            items={[
              { value: "clear", label: "Clear Glass" },
              { value: "regular", label: "Regular Glass" },
            ]}
          />
        </Modal.Body>
        <Modal.Footer>
          <Modal.Close>Close</Modal.Close>
        </Modal.Footer>
      </Modal>

      <Modal
        open={props.paywallOpen()}
        onOpenChange={(v) => props.paywallOpen.set(v)}
        preset="substageIndigo"
        title="QuotaView Pro"
        footer={
          <GlassGroup spacing={10}>
            <Button variant="secondary" onClick={() => props.paywallOpen.set(false)}>
              Not Now
            </Button>
            <Button
              variant="primary"
              onClick={() => {
                props.lastAction.set("Pro Activated");
                props.paywallOpen.set(false);
              }}
            >
              Activate Pro
            </Button>
          </GlassGroup>
        }
      >
        <InsetCard style={{ padding: SPACE[4], gap: 8 }}>
          <Text style={{ fontSize: TYPOGRAPHY.body.fontSize, fontWeight: "600", color: DARK_INK_TOKENS.primary }}>
            Floating Aurora Paywall Stage
          </Text>
          <Text style={{ fontSize: TYPOGRAPHY.bodySm.fontSize, lineHeight: TYPOGRAPHY.bodySm.lineHeight, color: DARK_INK_TOKENS.secondary }}>
            Built with FloatingAuroraShell (radius.2xl = 22pt), non-glass InsetCard, and GlassGroup(10) clear action buttons.
          </Text>
        </InsetCard>
        <Input
          monospace
          value={props.codeVal()}
          onValueChange={(v) => props.codeVal.set(v)}
          feedback={props.codeFeedback()}
          clearable
        />
      </Modal>

      <Sheet
        open={props.sheetOpen()}
        onOpenChange={(v) => props.sheetOpen.set(v)}
        snapPoints={[0.45, 0.8]}
        activeSnapPoint={props.sheetSnap()}
        setActiveSnapPoint={(s) => props.sheetSnap.set(s)}
        fullWidth={props.sheetFullWidth()}
        title="Liquid Glass Sheet"
        closeButton
      >
        <View style={{ gap: 12 }}>
          <Text style={{ fontSize: 13, color: tokens().muted }}>
            Drag vertically between 45% and 80% detents, or drag down to dismiss.
          </Text>
          <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
            <Text style={{ fontSize: 13, color: tokens().foreground }}>
              Full-width bottom drawer
            </Text>
            <Switch
              accessibilityLabel="Full Width Sheet"
              checked={props.sheetFullWidth()}
              onCheckedChange={(v) => props.sheetFullWidth.set(v)}
            />
          </View>
          <Button variant="primary" onClick={() => props.sheetOpen.set(false)}>
            Dismiss Sheet
          </Button>
        </View>
      </Sheet>
    </View>
  );
}
