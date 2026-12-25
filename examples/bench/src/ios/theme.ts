import type { BenchStressLevel, BenchThemeMode } from "./types";
import { datasetCountsFor } from "./types";

export interface Rng {
  next(): number;
  int(min: number, max: number): number;
  pick<T>(items: readonly T[]): T;
}

/** Mulberry32 deterministic PRNG so every benchmark run gets identical content & layout metrics. */
export function createRng(seed: number): Rng {
  let state = seed >>> 0;
  const next = (): number => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = Math.imul(state ^ (state >>> 15), 1 | state);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
  return {
    next,
    int(min: number, max: number): number {
      return min + Math.floor(next() * (max - min + 1));
    },
    pick<T>(items: readonly T[]): T {
      return items[Math.floor(next() * items.length)]!;
    },
  };
}

export interface BenchPalette {
  readonly bg: string;
  readonly surface: string;
  readonly card: string;
  readonly cardMuted: string;
  readonly border: string;
  readonly ink: string;
  readonly inkSecondary: string;
  readonly inkMuted: string;
  readonly accent: string;
  readonly green: string;
  readonly orange: string;
  readonly pink: string;
  readonly purple: string;
  readonly teal: string;
  readonly red: string;
  readonly chromeBg: string;
}

export function paletteFor(mode: BenchThemeMode): BenchPalette {
  if (mode === "dark") {
    return {
      bg: "#090c12",
      surface: "#111621",
      card: "#171e2c",
      cardMuted: "#1e2738",
      border: "rgba(255,255,255,0.10)",
      ink: "#f4f7fb",
      inkSecondary: "#b8c3d6",
      inkMuted: "#7d8ba3",
      accent: "#4da3ff",
      green: "#32d74b",
      orange: "#ff9f0a",
      pink: "#ff375f",
      purple: "#bf5af2",
      teal: "#64d2ff",
      red: "#ff453a",
      chromeBg: "rgba(17,22,33,0.84)",
    };
  }
  return {
    bg: "#f2f4f8",
    surface: "#ffffff",
    card: "#ffffff",
    cardMuted: "#edf1f7",
    border: "rgba(15,23,42,0.09)",
    ink: "#0f172a",
    inkSecondary: "#334155",
    inkMuted: "#64748b",
    accent: "#007aff",
    green: "#34c759",
    orange: "#ff9500",
    pink: "#ff2d55",
    purple: "#af52de",
    teal: "#32ade6",
    red: "#ff3b30",
    chromeBg: "rgba(255,255,255,0.88)",
  };
}

export const ART_PALETTES: readonly (readonly [string, string, string])[] = [
  ["#0a84ff", "#5e5ce6", "#bf5af2"],
  ["#ff375f", "#ff9f0a", "#ffd60a"],
  ["#30d158", "#00c7be", "#32ade6"],
  ["#5856d6", "#af52de", "#ff2d55"],
  ["#ff6b35", "#f7931e", "#ffd23f"],
  ["#0077b6", "#00b4d8", "#90e0ef"],
  ["#6c5ce7", "#a29bfe", "#fd79a8"],
  ["#10b981", "#06b6d4", "#3b82f6"],
];

export interface MailItem {
  readonly id: number;
  readonly sender: string;
  readonly initials: string;
  readonly subject: string;
  readonly preview: string;
  readonly time: string;
  readonly unread: boolean;
  readonly pinned: boolean;
  readonly flagged: boolean;
  readonly hasAttachment: boolean;
  readonly linkedMediaId: number;
  readonly tag: string;
  readonly avatarColor: string;
}

export interface MediaItem {
  readonly id: number;
  readonly title: string;
  readonly author: string;
  readonly category: "Design" | "Motion" | "Shaders" | "Photography";
  readonly resolution: string;
  readonly likes: number;
  readonly palette: readonly [string, string, string];
}

export interface CarouselStory {
  readonly id: number;
  readonly eyebrow: string;
  readonly title: string;
  readonly subtitle: string;
  readonly appName: string;
  readonly rating: string;
  readonly palette: readonly [string, string, string];
  readonly detailBullets: readonly string[];
}

export interface MapPlace {
  readonly id: string;
  readonly name: string;
  readonly category: string;
  readonly rating: string;
  readonly distance: string;
  readonly rx: number;
  readonly ry: number;
  readonly accent: string;
  readonly reviews: readonly { id: number; author: string; score: string; body: string }[];
}

export interface StickyEntry {
  readonly kind: "header" | "item";
  readonly id: string;
  readonly section: string;
  readonly sectionIndex: number;
  readonly badgeColor: string;
  readonly symbol: string;
  readonly name: string;
  readonly price: number;
  readonly deltaPct: number;
  readonly spark: readonly number[];
  readonly count: number;
}

export interface FeedSlide {
  readonly id: number;
  readonly author: string;
  readonly handle: string;
  readonly title: string;
  readonly caption: string;
  readonly trackTitle: string;
  readonly likes: number;
  readonly palette: readonly [string, string, string];
  readonly phase: number;
  readonly comments: readonly { id: number; user: string; text: string }[];
}

export interface DeckCard {
  readonly id: number;
  readonly title: string;
  readonly region: string;
  readonly subtitle: string;
  readonly matchPct: number;
  readonly tags: readonly string[];
  readonly palette: readonly [string, string, string];
}

export interface AlbumTrack {
  readonly id: number;
  readonly number: number;
  readonly title: string;
  readonly artist: string;
  readonly duration: string;
  readonly lossless: boolean;
}

const SENDERS = [
  "Maya Lin", "Alex Rivera", "Kenji Sato", "Elena Rostova", "Liam O'Connor",
  "Priya Nair", "Noah Brooks", "Sofia Rossi", "Devon Park", "Hana Takahashi",
];
const SUBJECTS = [
  "Design System v4 — Liquid Glass Motion Tokens",
  "Aurora Release Notes & Metal Frame Pacing",
  "Q4 Motion Physics Audit: Spring Velocity Handoff",
  "Photo Pack Attachments: Cupertino & Kyoto",
  "Shader Pipeline Review — SkSL Premultiplied Alpha",
  "NavigationStack Interactive Edge Swipe Spec",
  "Typography & SkParagraph Dynamic Type Metrics",
  "Accessibility Contrast & Squircle Corner Polish",
];
const PREVIEWS = [
  "Attached the latest interactive mockups and 120Hz frame capture timings for review before tonight's freeze.",
  "Updated the rubber-band overscroll curves and verified off-thread compositor handoff on ProMotion displays.",
  "Please check the shared media collection and confirm the cover art crops before we publish the build.",
  "Here is the breakdown of partial redraw coverage across nested cards, sticky headers, and floating glass bars.",
];
const TAGS = ["Design", "Engine", "Release", "Review", "Motion"];
const CATEGORIES: readonly MediaItem["category"][] = ["Design", "Motion", "Shaders", "Photography"];
const SECTORS = [
  "Graphics & Metal", "Design Systems", "Spatial Audio", "Core Motion", "Neural Compilers",
  "Display Pipelines", "Cloud Sync", "Haptics Lab", "Typography", "Camera ISP",
  "Battery & Thermal", "Media Codecs", "SwiftUI Patterns", "Shader Foundry", "Input Latency",
  "Windowing", "Accessibility", "Networking", "Storage & WAL", "Crypto & Auth",
  "Maps & Vector", "Health Metrics", "Audio DSP", "AR Compositor",
  "Layout Taffy", "QuickJS Runtime", "Skia Backend", "Vulkan Driver", "Metal Encoder",
  "Glyph Atlas", "Texture Pool", "Spring Solver", "Scroll Physics", "Gesture Arena",
  "Backdrop Blur", "Noise Shaders", "Theme Engine", "Localization", "Deep Linking",
  "Telemetry", "Frame Pacing", "Memory Profiler", "Packaging", "Signing",
  "Test Harness", "Golden Diff", "Bench Suite", "Release Ops",
];

export interface AppDatasets {
  readonly mails: MailItem[];
  readonly media: MediaItem[];
  readonly stories: CarouselStory[];
  readonly places: MapPlace[];
  readonly stickyRows: StickyEntry[];
  readonly stickyIndices: number[];
  readonly feedSlides: FeedSlide[];
  readonly deckCards: DeckCard[];
  readonly albumTracks: AlbumTrack[];
}

export function buildDatasets(stress: BenchStressLevel, seed: number): AppDatasets {
  const counts = datasetCountsFor(stress);
  const rng = createRng(seed);

  const mails: MailItem[] = Array.from({ length: counts.mailCount }, (_, i) => {
    const sender = SENDERS[i % SENDERS.length]!;
    const parts = sender.split(" ");
    const initials = `${parts[0]![0]}${parts[1] ? parts[1]![0] : ""}`;
    const subject =
      i % 4 === 0
        ? `Design Review #${i + 1} · ${SUBJECTS[i % SUBJECTS.length]!}`
        : `${SUBJECTS[i % SUBJECTS.length]!} #${i + 1}`;
    const palette = ART_PALETTES[i % ART_PALETTES.length]!;
    return {
      id: i + 1,
      sender,
      initials,
      subject,
      preview: PREVIEWS[i % PREVIEWS.length]!,
      time: i < 12 ? `${9 + (i % 12)}:${String((i * 7) % 60).padStart(2, "0")}` : `Dec ${25 - (i % 20)}`,
      unread: i % 3 === 0,
      pinned: i < 2,
      flagged: i % 5 === 0,
      hasAttachment: i % 2 === 0,
      linkedMediaId: (i % counts.mediaCount) + 1,
      tag: TAGS[i % TAGS.length]!,
      avatarColor: palette[0],
    };
  });

  const media: MediaItem[] = Array.from({ length: counts.mediaCount }, (_, i) => ({
    id: i + 1,
    title: i === 0 ? "Aurora Liquid Glass Study" : `${CATEGORIES[i % CATEGORIES.length]} Frame #${i + 1}`,
    author: SENDERS[i % SENDERS.length]!,
    category: CATEGORIES[i % CATEGORIES.length]!,
    resolution: i % 2 === 0 ? "4K · 120fps" : "HDR · P3",
    likes: 120 + rng.int(0, 880),
    palette: ART_PALETTES[i % ART_PALETTES.length]!,
  }));

  const stories: CarouselStory[] = Array.from({ length: counts.carouselCount }, (_, i) => ({
    id: i + 1,
    eyebrow: i % 2 === 0 ? "EDITOR'S CHOICE" : "MOTION SPOTLIGHT",
    title:
      i === 0
        ? "Aurora Glass Studio"
        : i === 1
          ? "Chromatic Shaders Pro"
          : `Fluid Craft Collection ${i + 1}`,
    subtitle: "120Hz spring choreography, overscroll stretch, and real-time SkSL refraction.",
    appName: i === 0 ? "Aurora Studio" : `Impasto Pack ${i + 1}`,
    rating: (4.6 + (i % 4) * 0.1).toFixed(1),
    palette: ART_PALETTES[i % ART_PALETTES.length]!,
    detailBullets: [
      "Zero-JS-callback off-thread compositor scroll linkage",
      "Continuous squircle radii with concentric nesting",
      "Dynamic Light & Dark theme material adaptation",
    ],
  }));

  const places: MapPlace[] = [
    {
      id: "place-cupertino",
      name: "Aurora Design Pavilion",
      category: "Architecture · Studio",
      rating: "4.9",
      distance: "0.4 km",
      rx: 0.28,
      ry: 0.34,
      accent: "#007aff",
      reviews: Array.from({ length: 14 }, (_, i) => ({
        id: i + 1,
        author: SENDERS[i % SENDERS.length]!,
        score: (4.5 + (i % 5) * 0.1).toFixed(1),
        body: `Acoustic glass atrium and tactile exhibition gallery — stop #${i + 1} highlights fluid gesture demos.`,
      })),
    },
    {
      id: "place-kyoto",
      name: "Kamo River Foundry",
      category: "Craft · Coffee",
      rating: "4.8",
      distance: "1.2 km",
      rx: 0.66,
      ry: 0.44,
      accent: "#34c759",
      reviews: Array.from({ length: 12 }, (_, i) => ({
        id: i + 1,
        author: SENDERS[(i + 3) % SENDERS.length]!,
        score: "4.8",
        body: `Minimal timber interior overlooking the river, ideal for testing outdoor contrast and legibility (#${i + 1}).`,
      })),
    },
    {
      id: "place-tokyo",
      name: "Shibuya Motion Lab",
      category: "Interactive · Media",
      rating: "4.9",
      distance: "2.1 km",
      rx: 0.48,
      ry: 0.62,
      accent: "#ff375f",
      reviews: Array.from({ length: 12 }, (_, i) => ({
        id: i + 1,
        author: SENDERS[(i + 5) % SENDERS.length]!,
        score: "4.9",
        body: `High-refresh projection hall demonstrating shader refraction and gesture-driven layouts (#${i + 1}).`,
      })),
    },
  ];

  const stickyRows: StickyEntry[] = [];
  const stickyIndices: number[] = [];
  for (let s = 0; s < counts.stickySections; s++) {
    const section = SECTORS[s % SECTORS.length]!;
    const badgeColor = ART_PALETTES[s % ART_PALETTES.length]![0];
    stickyIndices.push(stickyRows.length);
    stickyRows.push({
      kind: "header",
      id: `sec-${s}`,
      section,
      sectionIndex: s,
      badgeColor,
      symbol: "",
      name: section,
      price: 0,
      deltaPct: ((s % 7) - 2.5) * 0.8,
      spark: [],
      count: counts.stickyItemsPerSection,
    });
    for (let j = 0; j < counts.stickyItemsPerSection; j++) {
      const base = 40 + ((s * 17 + j * 13) % 420);
      const delta = ((rng.next() - 0.42) * 9.5);
      const spark = Array.from({ length: 14 }, (_, k) =>
        base + Math.sin(k * 0.6 + s + j) * 8 + delta * (k / 14),
      );
      stickyRows.push({
        kind: "item",
        id: `item-${s}-${j}`,
        section,
        sectionIndex: s,
        badgeColor,
        symbol: `${section.slice(0, 3).toUpperCase()}${j + 1}`,
        name: `${SENDERS[(s + j) % SENDERS.length]} · ${section}`,
        price: Number(base.toFixed(2)),
        deltaPct: Number(delta.toFixed(2)),
        spark,
        count: 0,
      });
    }
  }

  const feedSlides: FeedSlide[] = Array.from({ length: counts.feedSlides }, (_, i) => ({
    id: i + 1,
    author: SENDERS[i % SENDERS.length]!,
    handle: `@${SENDERS[i % SENDERS.length]!.toLowerCase().replace(/[^a-z]/g, "")}`,
    title: `Fluid Motion Reel #${i + 1}`,
    caption:
      "Full-screen vertical snap paging with active-only Canvas wave synthesis, Liquid Glass controls, and smooth comment sheet presentation.",
    trackTitle: `Original Sound · Glass Pulse ${i + 1}`,
    likes: 1240 + i * 73,
    palette: ART_PALETTES[i % ART_PALETTES.length]!,
    phase: i * 0.85,
    comments: Array.from({ length: 8 }, (_, c) => ({
      id: c + 1,
      user: SENDERS[(i + c + 1) % SENDERS.length]!,
      text: `The spring snap and off-thread motion on slide #${i + 1} feel super responsive!`,
    })),
  }));

  const deckCards: DeckCard[] = Array.from({ length: counts.deckCards }, (_, i) => ({
    id: i + 1,
    title: i === 0 ? "Midnight Glass Sessions" : `Curated Pick #${i + 1}`,
    region: ["Kyoto", "Cupertino", "Zurich", "Reykjavik", "Seoul"][i % 5]!,
    subtitle: "Drag freely with live tilt rotation, peeking deck depth, and velocity-inherited spring throw.",
    matchPct: 86 + (i % 14),
    tags: [TAGS[i % TAGS.length]!, TAGS[(i + 2) % TAGS.length]!, "120Hz"],
    palette: ART_PALETTES[i % ART_PALETTES.length]!,
  }));

  const albumTracks: AlbumTrack[] = Array.from({ length: counts.albumTracks }, (_, i) => ({
    id: i + 1,
    number: i + 1,
    title: [
      "Glass Horizon", "Rubber Band Echo", "Zero-Callback Drift", "Squircle Reflections",
      "ProMotion Dawn", "Velvet Spring", "Premultiplied Rain", "Off-Thread Nocturne",
    ][i % 8]! + (i >= 8 ? ` (Pt. ${Math.floor(i / 8) + 1})` : ""),
    artist: "Impasto Soundworks",
    duration: `${2 + (i % 4)}:${String((14 + i * 17) % 60).padStart(2, "0")}`,
    lossless: i % 2 === 0,
  }));

  return {
    mails,
    media,
    stories,
    places,
    stickyRows,
    stickyIndices,
    feedSlides,
    deckCards,
    albumTracks,
  };
}
