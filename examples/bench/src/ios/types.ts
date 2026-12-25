import type { Child, Component } from "impasto";

export type IosPageId =
  | "overview"
  | "list"
  | "grid"
  | "carousel"
  | "tab-bar"
  | "sheet"
  | "push"
  | "sticky-header"
  | "paging-feed"
  | "bento"
  | "form"
  | "card-stack"
  | "stretchy-header";

export type IosSceneId = Exclude<IosPageId, "overview">;

export type BenchStressLevel = "standard" | "heavy";

export type BenchThemeMode = "light" | "dark";

export interface RunConfig {
  readonly stress: BenchStressLevel;
  readonly seed: number;
  readonly minDurationMs: number;
  readonly startupStallMs: number;
  readonly stallProbeMs: number;
  readonly benchmarkMode: boolean;
}

export interface StressDatasetCounts {
  readonly mailCount: number;
  readonly mediaCount: number;
  readonly carouselCount: number;
  readonly stickySections: number;
  readonly stickyItemsPerSection: number;
  readonly feedSlides: number;
  readonly bentoCards: number;
  readonly deckCards: number;
  readonly albumTracks: number;
  readonly canvasHz: number;
}

export function datasetCountsFor(stress: BenchStressLevel): StressDatasetCounts {
  if (stress === "heavy") {
    return {
      mailCount: 4500,
      mediaCount: 1800,
      carouselCount: 36,
      stickySections: 48,
      stickyItemsPerSection: 24,
      feedSlides: 32,
      bentoCards: 18,
      deckCards: 90,
      albumTracks: 72,
      canvasHz: 60,
    };
  }
  return {
    mailCount: 1500,
    mediaCount: 600,
    carouselCount: 16,
    stickySections: 24,
    stickyItemsPerSection: 16,
    feedSlides: 16,
    bentoCards: 8,
    deckCards: 60,
    albumTracks: 32,
    canvasHz: 30,
  };
}

/** Normalized pointer sample relative to the target element's bounding rect (0..1, may exceed 0..1 for drags). */
export interface PointerSample {
  readonly elapsedMs: number;
  readonly rx: number;
  readonly ry: number;
  readonly phase: "down" | "move" | "up" | "cancel";
}

export type UserInput =
  | { readonly kind: "tap"; readonly rx?: number; readonly ry?: number }
  | { readonly kind: "doubleTap"; readonly rx?: number; readonly ry?: number }
  | { readonly kind: "text"; readonly text: string }
  | {
      readonly kind: "wheel";
      readonly dxPt: number;
      readonly dyPt: number;
      readonly steps?: number;
      readonly intervalMs?: number;
      readonly phased?: boolean;
      readonly momentum?: boolean;
      readonly momentumSteps?: number;
      readonly momentumDecay?: number;
    }
  | { readonly kind: "drag"; readonly samples: readonly PointerSample[] };

export type JourneyAssertionName =
  | "overview-mounted"
  | "inbox-opened"
  | "inbox-filtered"
  | "inbox-scrolled"
  | "inbox-mutated"
  | "inbox-row-swiped"
  | "grid-opened-from-mail"
  | "grid-favorited"
  | "grid-cols-4"
  | "grid-cols-2"
  | "grid-cols-3"
  | "grid-scrolled"
  | "inbox-revisited-with-anchor"
  | "carousel-opened"
  | "carousel-swiped"
  | "carousel-installed"
  | "tabbar-opened"
  | "tabbar-scrolled-today"
  | "tabbar-explore-active"
  | "tabbar-library-has-favorite"
  | "tabbar-search-active"
  | "tabbar-search-filtered"
  | "tabbar-today-anchor-preserved"
  | "sheet-opened-from-today"
  | "sheet-medium"
  | "sheet-large"
  | "sheet-scrolled"
  | "sheet-dismissed-cleanly"
  | "push-opened"
  | "push-depth-2"
  | "push-depth-3"
  | "push-depth-3-subtask"
  | "push-depth-4-and-subtask"
  | "push-cancel-preserves-depth"
  | "push-commit-pops-one"
  | "sticky-opened"
  | "sticky-scrolled-momentum"
  | "sticky-crossed-20-sections"
  | "sticky-filtered-and-followed"
  | "paging-opened"
  | "paging-swiped-8"
  | "paging-liked"
  | "paging-comments-opened"
  | "paging-comments-closed"
  | "bento-opened"
  | "bento-range-24h"
  | "bento-focused-hero"
  | "form-opened"
  | "form-airplane-on"
  | "form-dark-theme"
  | "form-diag-expanded"
  | "bento-reflects-form-settings"
  | "card-stack-opened"
  | "card-stack-cancelled"
  | "card-stack-threw-1"
  | "card-stack-threw-2"
  | "card-stack-undo-order"
  | "stretchy-opened"
  | "stretchy-rebound"
  | "stretchy-collapsed"
  | "stretchy-track-playing"
  | "revisit-library-inbox-grid-consistent"
  | "overview-checkpoint-clean";

export interface InputScriptStep {
  readonly id: string;
  readonly page: IosPageId;
  /** Stable testID registered in the target registry for coordinate lookup. */
  readonly target: string;
  readonly input: UserInput;
  readonly readyWhen: string;
  readonly expect: JourneyAssertionName;
  readonly timeoutMs: number;
  /** Optional wait after input dispatch for springs/flings to settle or run during probe. */
  readonly settleMs?: number;
  /** Trigger `--stall-probe` during this step's post-release autonomous motion window. */
  readonly stallProbe?: boolean;
  /** Optional motion phase tag for continuous timeline diagnostics. */
  readonly motionTag?: "autonomous-coast" | "autonomous-rebound" | "edge-handoff" | "window-swap" | "transition" | "interaction";
}

export interface IosSceneMeta {
  readonly id: IosSceneId;
  readonly order: number;
  readonly title: string;
  readonly swiftUiApi: string;
  readonly appArchetype: string;
  readonly impastoApis: readonly string[];
  readonly accent: string;
  readonly stressFocus: string;
  readonly Component: Component<{}>;
  readonly MiniPreview: Component<{ active: boolean }>;
}
