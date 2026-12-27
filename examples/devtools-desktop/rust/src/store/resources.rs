use std::collections::VecDeque;

use impasto::diagnostics::devtools_protocol::FrameRecord;
use serde::{Deserialize, Serialize};

use super::trim;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Sample {
    pub at_ms: f64,
    pub atlas_bytes: u64,
    pub atlas_entries: u32,
    pub atlas_hits: u32,
    pub atlas_misses: u32,
    pub atlas_evictions: u32,
    pub offscreen_peak_bytes: u64,
    pub image_resident_bytes: u64,
    pub textures: u32,
    pub layers: u32,
    pub pictures: u32,
    pub offscreen_passes: u32,
    pub direct_present: bool,
}

pub(crate) fn note(samples: &mut VecDeque<Sample>, frames: &[FrameRecord]) {
    for frame in frames {
        if !frame.timing.presented
            || samples
                .back()
                .is_some_and(|last| last.at_ms + 250. > frame.at_ms)
        {
            continue;
        }
        samples.push_back(Sample {
            at_ms: frame.at_ms,
            atlas_bytes: frame.raster.atlas_bytes,
            atlas_entries: frame.scene.atlas_entries,
            atlas_hits: frame.scene.atlas_hits,
            atlas_misses: frame.raster.atlas_misses,
            atlas_evictions: frame.raster.atlas_evictions,
            offscreen_peak_bytes: frame.raster.offscreen_peak_bytes,
            image_resident_bytes: frame.raster.image_resident_bytes,
            textures: frame.scene.textures,
            layers: frame.scene.layers,
            pictures: frame.scene.pictures,
            offscreen_passes: frame.raster.offscreen_passes,
            direct_present: frame.raster.direct_present,
        });
    }
    trim(samples, 300);
}
