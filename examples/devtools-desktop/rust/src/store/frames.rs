use std::collections::VecDeque;

use impasto::diagnostics::devtools_protocol::FrameRecord;
use serde::{Deserialize, Serialize};

use crate::types::FrameStats;

const CAPACITY: usize = 2400;
pub(crate) const LIVE_WINDOW_MS: f64 = 2_000.;
const IDLE_AFTER_MS: f64 = 500.;

#[derive(Clone)]
pub(crate) struct Frames {
    entries: VecDeque<FrameRecord>,
    monotonic_at: bool,
}

impl Default for Frames {
    fn default() -> Self {
        Self {
            entries: VecDeque::new(),
            monotonic_at: true,
        }
    }
}

impl Serialize for Frames {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.entries.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Frames {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let entries = VecDeque::<FrameRecord>::deserialize(deserializer)?;
        let monotonic_at = is_monotonic(&entries);
        Ok(Self {
            entries,
            monotonic_at,
        })
    }
}

fn is_monotonic(entries: &VecDeque<FrameRecord>) -> bool {
    let mut prev = f64::NEG_INFINITY;
    for frame in entries {
        if !frame.at_ms.is_finite() || frame.at_ms < prev {
            return false;
        }
        prev = frame.at_ms;
    }
    true
}

impl Frames {
    pub(crate) fn update(&mut self, reset: bool, entries: Vec<FrameRecord>) -> usize {
        let mut inserted = 0;
        if reset {
            self.entries.clear();
            self.monotonic_at = true;
        }
        for frame in entries {
            match self
                .entries
                .binary_search_by_key(&frame.id, |entry| entry.id)
            {
                Ok(index) if self.entries[index].revision < frame.revision => {
                    if !frame.at_ms.is_finite()
                        || (index > 0 && frame.at_ms < self.entries[index - 1].at_ms)
                        || (index + 1 < self.entries.len()
                            && frame.at_ms > self.entries[index + 1].at_ms)
                    {
                        self.monotonic_at = false;
                    }
                    self.entries[index] = frame;
                }
                Ok(_) => {}
                Err(0) if self.entries.len() >= CAPACITY => {}
                Err(index) => {
                    if !frame.at_ms.is_finite()
                        || (index > 0 && frame.at_ms < self.entries[index - 1].at_ms)
                        || (index < self.entries.len() && frame.at_ms > self.entries[index].at_ms)
                    {
                        self.monotonic_at = false;
                    }
                    self.entries.insert(index, frame);
                    inserted += 1;
                    if self.entries.len() > CAPACITY {
                        self.entries.pop_front();
                    }
                }
            }
        }
        inserted
    }

    pub(crate) fn get(&self, id: u64) -> Option<&FrameRecord> {
        self.entries
            .binary_search_by_key(&id, |entry| entry.id)
            .ok()
            .and_then(|index| self.entries.get(index))
    }

    pub(crate) fn entries(&self) -> &VecDeque<FrameRecord> {
        &self.entries
    }

    pub(crate) fn restore(&mut self) {
        let entries = std::mem::take(&mut self.entries).into();
        self.update(true, entries);
    }

    pub(crate) fn merge_older(&mut self, mut older: Self) {
        let newer: Vec<FrameRecord> = std::mem::take(&mut self.entries).into();
        older.update(false, newer);
        *self = older;
    }

    pub(crate) fn start_index_since(&self, cutoff: f64) -> Option<usize> {
        if !self.monotonic_at {
            return None;
        }
        let (first, second) = self.entries.as_slices();
        let idx = match first.last() {
            Some(last) if last.at_ms < cutoff => {
                first.len() + second.partition_point(|frame| frame.at_ms < cutoff)
            }
            _ => first.partition_point(|frame| frame.at_ms < cutoff),
        };
        Some(idx)
    }

    pub(crate) fn last_presented_ms(&self) -> Option<f64> {
        if self.monotonic_at {
            self.entries
                .iter()
                .rev()
                .find(|frame| frame.timing.presented)
                .map(|frame| frame.at_ms)
        } else {
            self.entries
                .iter()
                .filter(|frame| frame.timing.presented)
                .map(|frame| frame.at_ms)
                .max_by(f64::total_cmp)
        }
    }

    pub(crate) fn earliest_at_ms(&self) -> Option<f64> {
        if self.monotonic_at {
            self.entries.front().map(|frame| frame.at_ms)
        } else {
            self.entries
                .iter()
                .map(|frame| frame.at_ms)
                .min_by(f64::total_cmp)
        }
    }

    pub(crate) fn near_time(&self, time: f64) -> Option<&FrameRecord> {
        if self.entries.is_empty() {
            return None;
        }
        if !self.monotonic_at || !time.is_finite() {
            return self.entries.iter().min_by(|left, right| {
                (left.at_ms - time)
                    .abs()
                    .total_cmp(&(right.at_ms - time).abs())
            });
        }
        let (first, second) = self.entries.as_slices();
        let idx = match first.last() {
            Some(last) if last.at_ms <= time => {
                first.len() + second.partition_point(|frame| frame.at_ms <= time)
            }
            _ => first.partition_point(|frame| frame.at_ms <= time),
        };
        let pick_left = idx.checked_sub(1).and_then(|i| self.entries.get(i));
        let pick_right = self.entries.get(idx);
        match (pick_left, pick_right) {
            (Some(a), Some(b)) => {
                if (a.at_ms - time).abs() <= (b.at_ms - time).abs() {
                    Some(a)
                } else {
                    Some(b)
                }
            }
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }
}

pub(crate) fn refresh_budget(refresh_rate: Option<f32>) -> f64 {
    refresh_rate
        .filter(|hz| hz.is_finite() && *hz > 0.)
        .map_or(0., |hz| 1_000. / f64::from(hz))
}

pub(crate) fn is_split(frame: &FrameRecord) -> bool {
    frame.timing.topology.as_deref() != Some("shared")
}

pub(crate) fn ui_duration(frame: &FrameRecord) -> f64 {
    if frame.timing.compositor_only {
        0.
    } else {
        frame.timing.ui_ms
    }
}

pub(crate) fn cpu_duration(frame: &FrameRecord) -> f64 {
    let ui = ui_duration(frame);
    if is_split(frame) {
        ui.max(frame.timing.raster_ms)
    } else {
        (ui + frame.timing.raster_ms).max(frame.timing.work_ms)
    }
}

pub(crate) fn gpu_duration(frame: &FrameRecord) -> f64 {
    frame.gpu.frame_span_us.unwrap_or_default().max(0.) / 1_000.
}

pub(crate) fn stage_duration(frame: &FrameRecord) -> f64 {
    cpu_duration(frame).max(gpu_duration(frame))
}

pub(crate) fn effective_budget(frame: &FrameRecord, fallback_budget: f64) -> f64 {
    if frame.timing.budget_ms.is_finite() && frame.timing.budget_ms > 0. {
        frame.timing.budget_ms
    } else if fallback_budget.is_finite() && fallback_budget > 0. {
        fallback_budget
    } else {
        0.
    }
}

#[derive(Clone, Copy)]
pub(crate) struct StageFlags {
    pub ui: bool,
    pub raster: bool,
    pub gpu: bool,
}

impl StageFlags {
    pub(crate) fn any(self) -> bool {
        self.ui || self.raster || self.gpu
    }
}

pub(crate) fn stage_flags(frame: &FrameRecord, fallback_budget: f64) -> StageFlags {
    let budget = effective_budget(frame, fallback_budget);
    let ui = ui_duration(frame);
    let raster = frame.timing.raster_ms;
    let (ui_over, raster_over) = if is_split(frame) {
        (budget > 0. && ui > budget, budget > 0. && raster > budget)
    } else {
        let cpu_over = budget > 0. && cpu_duration(frame) > budget;
        let ui_dominant = !frame.timing.compositor_only && ui >= raster;
        (cpu_over && ui_dominant, cpu_over && !ui_dominant)
    };
    StageFlags {
        ui: !frame.timing.compositor_only && (frame.timing.ui_over_budget || ui_over),
        raster: frame.timing.raster_over_budget || raster_over,
        gpu: frame.timing.gpu_over_budget || (budget > 0. && gpu_duration(frame) > budget),
    }
}

pub(crate) fn failed_or_skipped(frame: &FrameRecord) -> bool {
    !frame.timing.presented || frame.timing.skip_reason.is_some()
}

fn dropped_with_flags(frame: &FrameRecord, fallback_budget: f64, flags: StageFlags) -> u32 {
    let budget = effective_budget(frame, fallback_budget);
    let stage = stage_duration(frame);
    let stage_dropped = if budget > 0. && stage > budget {
        ((stage / budget).ceil() - 1.).max(1.) as u32
    } else {
        0
    };
    stage_dropped.max(u32::from(failed_or_skipped(frame) || flags.any()))
}

pub(crate) fn dropped_vsyncs(frame: &FrameRecord, fallback_budget: f64) -> u32 {
    dropped_with_flags(frame, fallback_budget, stage_flags(frame, fallback_budget))
}

pub(crate) fn is_idle(now_ms: f64, latest_presented_ms: Option<f64>) -> bool {
    latest_presented_ms.is_none_or(|at_ms| now_ms - at_ms >= IDLE_AFTER_MS)
}

pub(crate) fn stats<'a>(
    frames: impl Iterator<Item = &'a FrameRecord>,
    fallback_budget: f64,
) -> FrameStats {
    summarize(frames, false, None, fallback_budget)
}

pub(crate) fn live_stats<'a>(
    frames: impl Iterator<Item = &'a FrameRecord>,
    idle: bool,
    window_ms: f64,
    fallback_budget: f64,
) -> FrameStats {
    summarize(frames, idle, Some(window_ms), fallback_budget)
}

fn summarize<'a>(
    frames: impl Iterator<Item = &'a FrameRecord>,
    idle: bool,
    window_ms: Option<f64>,
    fallback_budget: f64,
) -> FrameStats {
    let mut entries: Vec<_> = frames.collect();
    entries.sort_unstable_by(|a, b| a.at_ms.total_cmp(&b.at_ms).then(a.id.cmp(&b.id)));
    let mut stats = FrameStats {
        count: u32::try_from(entries.len()).unwrap_or(u32::MAX),
        idle,
        on_time_pct: 100.,
        budget_ms: entries.last().map_or(fallback_budget, |frame| {
            effective_budget(frame, fallback_budget)
        }),
        ..FrameStats::default()
    };
    let Some((first, last)) = entries.first().zip(entries.last()) else {
        return stats;
    };

    let mut work = Vec::with_capacity(entries.len());
    let mut latency = Vec::with_capacity(entries.len());
    let mut composited = 0;
    let mut worst: Option<(u64, f64)> = None;
    for frame in &entries {
        let stage = stage_duration(frame);
        if worst.is_none_or(|(_, best)| stage > best) {
            worst = Some((frame.id, stage));
        }
        work.push(stage);
        latency.push(frame.timing.e2e_ms);
        let flags = stage_flags(frame, fallback_budget);
        let dropped = dropped_with_flags(frame, fallback_budget, flags);
        stats.ui_jank_count += u32::from(flags.ui);
        stats.raster_jank_count += u32::from(flags.raster);
        stats.gpu_jank_count += u32::from(flags.gpu);
        stats.jank_count += u32::from(flags.any() || failed_or_skipped(frame));
        stats.dropped_frames = stats.dropped_frames.saturating_add(dropped);
        stats.hitch_ms += f64::from(dropped) * effective_budget(frame, fallback_budget);
        stats.presented_count += u32::from(frame.timing.presented);
        stats.failed_present_count +=
            u32::from(!frame.timing.presented && frame.timing.present_error.is_some());
        stats.wake_count += u32::from(frame.timing.trigger == "wake");
        composited += u32::from(frame.timing.compositor_only);
    }
    work.sort_unstable_by(f64::total_cmp);
    latency.sort_unstable_by(f64::total_cmp);
    let count = f64::from(stats.count);
    let window_sec = window_ms
        .unwrap_or_else(|| (last.at_ms - first.at_ms).max(stats.budget_ms.max(1.)))
        / 1_000.;
    stats.mean_ms = work.iter().sum::<f64>() / count;
    stats.p50_ms = percentile(&work, 50);
    stats.p95_ms = percentile(&work, 95);
    stats.max_ms = percentile(&work, 100);
    stats.p95_e2e_ms = percentile(&latency, 95);
    stats.hitch_ms_per_sec = stats.hitch_ms / window_sec;
    stats.on_time_count = stats.count.saturating_sub(stats.jank_count);
    stats.worst_frame_id = worst.map(|(id, _)| id.to_string());
    stats.on_time_pct = f64::from(stats.on_time_count) / count * 100.;
    stats.compositor_pct = f64::from(composited) / count * 100.;
    if !idle {
        stats.present_rate_hz = f64::from(stats.presented_count) / window_sec;
        stats.burst_fps = detect_burst_fps(&entries, stats.budget_ms, fallback_budget);
    }
    stats
}

fn percentile(sorted: &[f64], percent: usize) -> f64 {
    sorted[(sorted.len() * percent).div_ceil(100) - 1]
}

// Include failed frames between successful presents in the selected burst.
fn detect_burst_fps(entries: &[&FrameRecord], budget: f64, fallback_budget: f64) -> Option<f64> {
    if budget <= 0. {
        return None;
    }
    let gap_ms = (2.5 * budget).max(50.);
    let mut start = 0;
    let mut previous = None;
    let mut presented = 0;
    let mut burst = None;
    for (index, frame) in entries
        .iter()
        .enumerate()
        .filter(|(_, frame)| frame.timing.presented)
    {
        if previous.is_none_or(|at| frame.at_ms - at > gap_ms) {
            start = index;
            presented = 0;
        }
        previous = Some(frame.at_ms);
        presented += 1;
        if presented >= 3 {
            burst = Some((start, index, presented));
        }
    }
    let (start, end, presented) = burst?;
    let dropped: f64 = entries[start..=end]
        .iter()
        .map(|frame| f64::from(dropped_vsyncs(frame, fallback_budget)))
        .sum();
    Some(1_000. / budget * f64::from(presented) / (f64::from(presented) + dropped))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_backfill_replaces_only_the_matching_newer_revision() {
        let mut frames = Frames::default();
        let frame = |id, revision| FrameRecord {
            id,
            revision,
            ..FrameRecord::default()
        };
        frames.update(
            false,
            vec![frame(1, 2), frame(2, 3), frame(1, 4), frame(1, 3)],
        );
        assert_eq!(frames.entries().len(), 2);
        assert_eq!(frames.get(1).map(|frame| frame.revision), Some(4));
        frames.update(true, vec![frame(3, 12)]);
        assert!(frames.get(1).is_none());
    }
    fn sample(id: u64, at_ms: f64) -> FrameRecord {
        FrameRecord {
            id,
            at_ms,
            timing: impasto::diagnostics::devtools_protocol::FrameTimingRecord {
                presented: true,
                budget_ms: 1000. / 60.,
                ui_ms: 3.,
                raster_ms: 4.,
                e2e_ms: 7.,
                trigger: "wake".to_owned(),
                ..Default::default()
            },
            ..FrameRecord::default()
        }
    }

    #[test]
    fn no_frames_or_periodic_wakes_do_not_register_hitches() {
        let empty = live_stats(std::iter::empty(), true, 2_000., 1000. / 60.);
        assert!(empty.idle);
        assert_eq!(empty.count, 0);
        assert_eq!(empty.on_time_pct, 100.);
        assert_eq!(empty.present_rate_hz, 0.);
        assert_eq!(empty.burst_fps, None);
        let frames: Vec<_> = (0..10_u32)
            .map(|i| sample(u64::from(i), f64::from(i) * 200.))
            .collect();
        let live = live_stats(frames.iter(), false, 2_000., 0.);
        assert_eq!(live.hitch_ms_per_sec, 0.);
        assert_eq!(live.present_rate_hz, 5.);
        assert_eq!(live.burst_fps, None);
        assert_eq!(live.wake_count, 10);
    }

    #[test]
    fn burst_cadence_excludes_periodic_wakes_and_counts_failures_in_the_burst() {
        let mut frames: Vec<_> = (0..7_u32)
            .map(|i| sample(u64::from(i), f64::from(i) * 200.))
            .collect();
        for i in 0..30_u32 {
            let mut frame = sample(u64::from(i + 7), 1500. + f64::from(i) * (1000. / 60.));
            frame.timing.trigger = "vsync".to_owned();
            frames.push(frame);
        }
        let live = live_stats(frames.iter(), false, 2_000., 0.);
        assert_eq!(live.present_rate_hz, 18.5);
        assert!((live.burst_fps.unwrap() - 60.).abs() < 1e-9);
        frames[15].timing.presented = false;
        frames[15].timing.present_error = Some("acquire missed".to_owned());
        let live = live_stats(frames.iter(), false, 2_000., 0.);
        assert!((live.burst_fps.unwrap() - 58.).abs() < 1e-9);
        assert_eq!(live.failed_present_count, 1);
        assert_eq!(live.dropped_frames, 1);
        let now = frames.last().unwrap().at_ms + 510.;
        assert!(is_idle(now, frames.last().map(|frame| frame.at_ms)));
        let idle = live_stats(frames.iter(), true, 2_000., 0.);
        assert_eq!(idle.present_rate_hz, 0.);
        assert_eq!(idle.burst_fps, None);
        assert_eq!(idle.hitch_ms_per_sec, live.hitch_ms_per_sec);
        assert_eq!(idle.p95_ms, live.p95_ms);
    }

    #[test]
    fn overlapping_split_stages_report_throughput_and_e2e_separately() {
        let frames: Vec<_> = (0..60_u32)
            .map(|i| {
                let mut frame = sample(u64::from(i), f64::from(i) * (1000. / 60.));
                frame.timing.ui_ms = 10.;
                frame.timing.raster_ms = 10.;
                frame.timing.e2e_ms = 20.;
                frame.timing.work_ms = 20.;
                frame.timing.missed_vsync = true;
                frame.gpu = impasto::diagnostics::devtools_protocol::GpuTiming {
                    frame_span_us: Some(8000.),
                    ..Default::default()
                };
                frame
            })
            .collect();
        let live = live_stats(frames.iter(), false, 1_000., 0.);
        assert_eq!(live.p95_ms, 10.);
        assert_eq!(live.p95_e2e_ms, 20.);
        assert_eq!(live.on_time_pct, 100.);
        assert_eq!(live.present_rate_hz, 60.);
        assert!((live.burst_fps.unwrap() - 60.).abs() < 1e-9);
        assert_eq!(live.dropped_frames, 0);
        assert_eq!(live.hitch_ms_per_sec, 0.);
    }

    #[test]
    fn stage_attribution_and_full_refresh_intervals_use_the_effective_budget() {
        let mut entries: Vec<_> = (0..59_u32)
            .map(|i| sample(u64::from(i), f64::from(i) * (1000. / 60.)))
            .collect();
        entries[1].timing.raster_ms = 25.;
        let live = live_stats(entries.iter(), false, 1_000., 0.);
        assert_eq!(live.dropped_frames, 1);
        assert_eq!(live.hitch_ms_per_sec, 1000. / 60.);
        assert!((live.on_time_pct - 98.3).abs() < 0.01);
        assert_eq!(live.present_rate_hz, 59.);
        assert!((live.burst_fps.unwrap() - 59.).abs() < 1e-9);
        let mut shared = sample(1, 0.);
        shared.timing.topology = Some("shared".to_owned());
        shared.timing.ui_ms = 10.;
        shared.timing.raster_ms = 8.;
        shared.timing.budget_ms = 0.;
        let mut gpu = sample(2, 10.);
        gpu.gpu = impasto::diagnostics::devtools_protocol::GpuTiming {
            frame_span_us: Some(49_000.),
            ..Default::default()
        };
        let mut raster = sample(3, 20.);
        raster.timing.raster_ms = 50.;
        let fallback = refresh_budget(Some(60.));
        let stats = live_stats(
            [&shared, &gpu, &raster].into_iter(),
            false,
            1_000.,
            fallback,
        );
        assert_eq!(
            (
                stats.ui_jank_count,
                stats.raster_jank_count,
                stats.gpu_jank_count
            ),
            (1, 1, 1)
        );
        assert_eq!(stats.dropped_frames, 5);
        assert!((stats.hitch_ms_per_sec - 83.3333).abs() < 0.001);
    }

    #[test]
    fn monotonic_index_tracks_out_of_order_fallback_and_recovers_after_restore() {
        let mut frames = Frames::default();
        assert!(frames.monotonic_at);
        frames.update(false, vec![sample(1, 10.), sample(2, 20.), sample(3, 30.)]);
        assert!(frames.monotonic_at);
        assert_eq!(frames.start_index_since(20.), Some(1));
        assert_eq!(frames.near_time(19.).map(|f| f.id), Some(2));

        // Inserting an out-of-order timestamp clears `monotonic_at` and falls back cleanly.
        frames.update(false, vec![sample(4, 15.)]);
        assert!(!frames.monotonic_at);
        assert_eq!(frames.start_index_since(20.), None);
        assert_eq!(frames.near_time(16.).map(|f| f.id), Some(4));

        // Resetting or restoring from a monotonic entry sequence recovers `monotonic_at`.
        frames.update(
            false,
            vec![FrameRecord {
                revision: 1,
                ..sample(4, 40.)
            }],
        );
        assert!(!frames.monotonic_at);
        frames.restore();
        assert!(frames.monotonic_at);
        assert_eq!(frames.start_index_since(20.), Some(1));
        assert_eq!(frames.near_time(39.).map(|f| f.id), Some(4));
    }

    #[test]
    fn on_time_count_matches_on_time_pct_and_tracks_window_worst_frame() {
        let mut records: Vec<FrameRecord> = (1_u64..=10)
            .map(|id| FrameRecord {
                id,
                at_ms: id as f64 * 10.,
                timing: impasto::diagnostics::devtools_protocol::FrameTimingRecord {
                    presented: true,
                    budget_ms: 10.,
                    ui_ms: if id == 7 { 25. } else { 4. },
                    e2e_ms: if id == 7 { 25. } else { 4. },
                    ..Default::default()
                },
                ..Default::default()
            })
            .collect();
        let summary = stats(records.iter(), 10.);
        assert_eq!(summary.count, 10);
        assert_eq!(summary.jank_count, 1);
        assert_eq!(summary.on_time_count, 9);
        assert_eq!(summary.dropped_frames, 2);
        assert!((summary.on_time_pct - 90.0).abs() < 0.01);
        assert_eq!(summary.worst_frame_id.as_deref(), Some("7"));
        // Dropped problem filter matches the same over-budget frame.
        assert!(crate::analyzer::gantt::matches_problem(
            &records[6],
            10.,
            "dropped"
        ));
        records.clear();
    }
}
