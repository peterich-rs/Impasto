import {
  cleanup,
  computed,
  createScrollController,
  effect,
  List,
  signal,
  Text,
  untracked,
  View,
  type Child,
} from "impasto";
import { bindMotion, motionValue, play, spring } from "impasto/motion";
import { SearchField } from "@impasto/glisse";
import { dragVelocityToPerSec, registerTarget } from "../gestures";
import type { BenchStore } from "../store";
import { paletteFor, type MailItem } from "../theme";
import { ActionPill, AvatarBadge, StatusTag } from "../widgets";

function SwipeableMailRow(props: {
  item: () => MailItem;
  index: () => number;
  visibleStart: () => number;
  store: BenchStore;
}): Child {
  const pal = () => paletteFor(props.store.theme());
  const offsetX = motionValue(0);
  let dragStart = 0;
  let dragAccumX = 0;
  let rowNode: import("impasto").Node | null = null;

  cleanup(() => {
    offsetX.dispose();
  });

  const isTargetRow = () => props.index() === props.visibleStart() + 1;
  effect(() => {
    if (isTargetRow() && rowNode) {
      registerTarget("list-visible-row", rowNode);
    }
  });
  const favCount = () => props.store.favoriteMediaIds().length;
  const isSelected = () => props.store.mailSelectedId() === props.item().id;
  const wasSwiped = () => props.store.mailSwipedIds().includes(props.item().id);

  return (
    <View style={{ overflow: "hidden", position: "relative" }}>
      {/* Underlay swipe action slots */}
      <View
        style={{
          position: "absolute",
          top: 0,
          bottom: 0,
          left: 0,
          right: 0,
          flexDirection: "row",
          justifyContent: "space-between",
          alignItems: "center",
          paddingHorizontal: 18,
          backgroundColor: pal().cardMuted,
        }}
      >
        <View
          style={{
            paddingHorizontal: 10,
            paddingVertical: 5,
            borderRadius: 8,
            backgroundColor: pal().accent,
          }}
        >
          <Text style={{ color: "#ffffff", fontSize: 11, fontWeight: "700" }}>Pin / Read</Text>
        </View>
        <View
          style={{
            paddingHorizontal: 10,
            paddingVertical: 5,
            borderRadius: 8,
            backgroundColor: pal().orange,
          }}
        >
          <Text style={{ color: "#ffffff", fontSize: 11, fontWeight: "700" }}>Archive</Text>
        </View>
      </View>

      {/* Foreground interactive row */}
      <View
        ref={(node) => {
          rowNode = node;
          if (node) bindMotion(node, { translateX: offsetX });
          if (isTargetRow()) registerTarget("list-visible-row", node);
        }}
        testID={isTargetRow() ? "list-visible-row" : undefined}
        dragClaim="horizontal"
        onDragBegin={() => {
          dragStart = offsetX.get();
          dragAccumX = 0;
        }}
        onDragBy={(dx) => {
          dragAccumX += dx;
          const next = Math.max(-110, Math.min(96, dragStart + dragAccumX));
          offsetX.set(next);
          if (Math.abs(next) > 28) {
            const id = props.item().id;
            if (!props.store.mailSwipedIds().includes(id)) {
              props.store.mailSwipedIds.update((prev) => [...prev, id]);
            }
          }
        }}
        onDragEnd={(vx) => {
          const cur = offsetX.get();
          const vel = dragVelocityToPerSec(vx);
          if (Math.abs(cur) > 22 || Math.abs(vel) > 240) {
            const id = props.item().id;
            if (!props.store.mailSwipedIds().includes(id)) {
              props.store.mailSwipedIds.update((prev) => [...prev, id]);
            }
          }
          play(spring(offsetX, 0, { stiffness: 380, damping: 28, velocity: vel }));
        }}
        onClick={() => props.store.mailSelectedId.set(props.item().id)}
        style={{
          backgroundColor: isSelected() ? pal().cardMuted : pal().card,
          paddingHorizontal: 14,
          paddingVertical: 11,
          flexDirection: "row",
          alignItems: "flex-start",
          gap: 11,
        }}
      >
        <AvatarBadge
          initials={props.item().initials}
          color={props.item().avatarColor}
          size={36}
          unread={props.item().unread}
        />
        <View style={{ flex: 1, gap: 3 }}>
          <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
            <Text
              style={{
                fontSize: 13,
                fontWeight: props.item().unread ? "700" : "600",
                color: pal().ink,
                flex: 1,
              }}
            >
              {props.item().sender}
            </Text>
            <Text style={{ fontSize: 11, color: pal().inkMuted }}>{props.item().time}</Text>
          </View>
          <Text
            style={{ fontSize: 12, fontWeight: "600", color: pal().inkSecondary }}
          >
            {props.item().subject}
          </Text>
          <Text style={{ fontSize: 11, color: pal().inkMuted }}>
            {props.item().preview}
          </Text>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 6, marginTop: 2 }}>
            <StatusTag label={props.item().tag} color={props.item().avatarColor} />
            <If when={props.item().hasAttachment}>
              <StatusTag
                label={favCount() > 0 ? `Photo · ${favCount()} ★` : "Photo Pack"}
                color={pal().purple}
              />
            </If>
            <If when={wasSwiped()}>
              <StatusTag label="Swiped" color={pal().green} />
            </If>
          </View>
        </View>
      </View>
    </View>
  );
}

export function ListScene(props: { store: BenchStore }): Child {
  const pal = () => paletteFor(props.store.theme());
  const controller = createScrollController();
  const visibleStart = signal(0);

  const mailFilterPredicate = computed(() => {
    const q = props.store.mailSearch().trim().toLowerCase();
    const mode = props.store.mailFilter();
    if (!q && mode === "all") return null;
    return (m: MailItem) => {
      if (mode === "unread" && !m.unread) return false;
      if (mode === "flagged" && !m.flagged) return false;
      if (mode === "attachments" && !m.hasAttachment) return false;
      return (
        !q ||
        m.subject.toLowerCase().includes(q) ||
        m.sender.toLowerCase().includes(q) ||
        m.tag.toLowerCase().includes(q)
      );
    };
  });

  // Restore saved scroll anchor once on mount without creating a reactive feedback loop.
  const initialY = untracked(() => props.store.mailScrollY());
  if (initialY > 1) {
    queueMicrotask(() => {
      controller.scrollTo(0, initialY, false);
    });
  }

  const unsubPhase = controller.onPhaseChange((phase) => {
    if (phase === "idle" && !mailFilterPredicate()) {
      const y = controller.offset().y;
      if (y > 0) props.store.mailScrollY.set(y);
    }
  });

  cleanup(() => {
    unsubPhase();
  });

  return (
    <View style={{ flex: 1, backgroundColor: pal().bg }}>
      {/* Top Inbox header & real interactive search / filter / cross-page links */}
      <View
        style={{
          paddingHorizontal: 14,
          paddingTop: 10,
          paddingBottom: 10,
          gap: 8,
          backgroundColor: pal().surface,
          borderBottomWidth: 0.5,
          borderColor: pal().border,
        }}
      >
        <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
          <View>
            <Text style={{ fontSize: 18, fontWeight: "700", color: pal().ink }}>Inbox</Text>
            <Text style={{ fontSize: 11, color: pal().inkMuted }}>
              {`${props.store.mailStore.length} threads · ${props.store.favoriteMediaIds().length} saved photos · y=${Math.round(props.store.mailScrollY())}`}
            </Text>
          </View>
          <View style={{ flexDirection: "row", gap: 6 }}>
            <ActionPill
              testID="list-new-mail-btn"
              label="+ Mail"
              palette={pal()}
              filled
              onPress={() => props.store.insertNewMail()}
            />
            <ActionPill
              testID="list-open-grid-btn"
              label="Attachments →"
              accent={pal().purple}
              palette={pal()}
              onPress={() => props.store.navigate("grid")}
            />
            <ActionPill
              testID="list-open-carousel-btn"
              label="Featured →"
              accent={pal().pink}
              palette={pal()}
              onPress={() => props.store.navigate("carousel")}
            />
          </View>
        </View>

        <View testID="list-search-input">
          <SearchField
            inputRef={(n) => registerTarget("list-search-input", n)}
            value={props.store.mailSearch()}
            placeholder="Search threads, Design, Motion..."
            onValueChange={(text) => props.store.mailSearch.set(text)}
          />
        </View>

        <View style={{ flexDirection: "row", gap: 6 }}>
          <Each of={["all", "unread", "flagged", "attachments"] as const}>
            {(chip) => (
              <ActionPill
                testID={`list-filter-${chip()}`}
                label={chip() === "all" ? "All" : chip() === "unread" ? "Unread" : chip() === "flagged" ? "Flagged" : "Attachments"}
                palette={pal()}
                filled={props.store.mailFilter() === chip()}
                onPress={() => props.store.mailFilter.set(chip())}
              />
            )}
          </Each>
        </View>
      </View>

      {/* Single persistent virtualized List backed by ListStore with reactive filter projection */}
      <View
        ref={(n) => registerTarget("list-scroll", n)}
        testID="list-scroll"
        style={{ flex: 1, minHeight: 0 }}
      >
        <List
          store={props.store.mailStore}
          filter={mailFilterPredicate()}
          controller={controller}
          estimatedItemHeight={94}
          separator={{ color: pal().border, thickness: 0.5, insetStart: 60 }}
          itemAnimation={{ enabled: true, stiffness: 360, damping: 30 }}
          onRangeChange={({ visible }) => {
            visibleStart.set(visible.start);
            if (!mailFilterPredicate()) {
              const off = controller.offset().y;
              if (off > 0) props.store.mailScrollY.set(off);
            }
          }}
          style={{ flex: 1 }}
          renderItem={(item, idx) => (
            <SwipeableMailRow item={item} index={idx} visibleStart={visibleStart} store={props.store} />
          )}
        />
      </View>
    </View>
  );
}

export function ListMiniPreview(props: { active: boolean }): Child {
  const shift = motionValue(0);
  const running = signal(false);
  let handle: { stop(): void } | null = null;

  effect(() => {
    const isActive = props.active;
    if (isActive && !running()) {
      running.set(true);
      handle = play(spring(shift, -18, { stiffness: 180, damping: 20 }));
    } else if (!isActive && running()) {
      running.set(false);
      handle?.stop();
      handle = play(spring(shift, 0, { stiffness: 220, damping: 24 }));
    }
  });

  cleanup(() => {
    handle?.stop();
    shift.dispose();
  });

  return (
    <View style={{ flex: 1, overflow: "hidden", padding: 6, gap: 4 }}>
      <View style={{ height: 10, borderRadius: 4, backgroundColor: "#007aff" }} />
      <View ref={(n) => { if (n) bindMotion(n, { translateY: shift }); }} style={{ gap: 4 }}>
        <Each of={[0, 1, 2, 3, 4, 5]}>
          {(i) => (
            <View
              style={{
                height: 11,
                borderRadius: 4,
                backgroundColor: i() % 2 === 0 ? "#dbeafe" : "#e2e8f0",
              }}
            />
          )}
        </Each>
      </View>
    </View>
  );
}
