use std::{fs, io::Cursor, path::PathBuf, sync::Mutex};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const TILE_WIDTH: usize = 160;
const TILE_HEIGHT: usize = 120;
static UPDATE_LOCK: Mutex<()> = Mutex::new(());

pub(in crate::tests) struct Sheet {
    pub name: &'static str,
    pub columns: usize,
    pub dpr: f32,
    pub tiles: &'static [&'static str],
}

impl Sheet {
    pub fn check(&self, mut render: impl FnMut(usize) -> Vec<u8>) {
        assert_eq!(self.tiles.len() % self.columns, 0);
        let rows = self.tiles.len() / self.columns;
        let width = self.columns * TILE_WIDTH;
        let height = rows * TILE_HEIGHT;
        let mut rgba = vec![0; width * height * 4];
        for index in 0..self.tiles.len() {
            let tile = render(index);
            assert_eq!(tile.len(), TILE_WIDTH * TILE_HEIGHT * 4);
            let x = index % self.columns * TILE_WIDTH;
            let y = index / self.columns * TILE_HEIGHT;
            for (dy, row) in tile.as_chunks::<{ TILE_WIDTH * 4 }>().0.iter().enumerate() {
                let offset = ((y + dy) * width + x) * 4;
                rgba[offset..offset + row.len()].copy_from_slice(row);
            }
        }
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/tests/goldens");
        let png = root.join(format!("{}.png", self.name));
        let manifest = root.join("manifest.json");
        let update = std::env::var_os("IMPASTO_GOLDEN_UPDATE").as_deref() == Some("1".as_ref());
        let _update_guard = update.then(|| UPDATE_LOCK.lock().unwrap());
        let mut catalog: Value = match fs::read(&manifest) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap(),
            Err(error) if update && error.kind() == std::io::ErrorKind::NotFound => {
                json!({"schema": 1, "sheets": {}})
            }
            Err(error) => panic!("{}: {error}", manifest.display()),
        };
        assert_eq!(catalog["schema"], 1);
        let metadata = json!({
            "width": width, "height": height, "tile_grid": [self.columns, rows],
            "tile_names": self.tiles, "dpr": self.dpr,
        });
        if update {
            fs::create_dir_all(&root).unwrap();
            let bytes = encode(width, height, &rgba);
            let mut entry = metadata;
            entry["sha256"] = json!(digest(&bytes));
            let previous = &catalog["sheets"][self.name];
            entry["thresholds"] = previous.get("thresholds").cloned().unwrap_or_else(|| {
                json!({
                    "flat_max_diff": 2, "edge_tol": 6, "edge_outlier_ratio": 0.001,
                    "hard_max_diff": 16, "psnr_db": 42.0,
                })
            });
            if let Some(overrides) = previous.get("flat_max_diff_by_tile") {
                entry["flat_max_diff_by_tile"] = overrides.clone();
            }
            if let Some(overrides) = previous.get("thresholds_by_tile") {
                entry["thresholds_by_tile"] = overrides.clone();
            }
            catalog["sheets"][self.name] = entry;
            fs::write(png, bytes).unwrap();
            fs::write(
                manifest,
                serde_json::to_string_pretty(&catalog).unwrap() + "\n",
            )
            .unwrap();
            return;
        }
        let entry = &catalog["sheets"][self.name];
        for (key, value) in metadata.as_object().unwrap() {
            assert_eq!(&entry[key], value, "{} metadata: {key}", self.name);
        }
        let png = fs::read(&png).unwrap_or_else(|error| panic!("{}: {error}", png.display()));
        assert_eq!(entry["sha256"], digest(&png));
        let mut reader = png::Decoder::new(Cursor::new(&png)).read_info().unwrap();
        let mut expected = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut expected).unwrap();
        assert_eq!(info.color_type, png::ColorType::Rgba);
        assert_eq!(info.bit_depth, png::BitDepth::Eight);
        assert_eq!([info.width as usize, info.height as usize], [width, height]);
        let tile_limits: Vec<_> = self
            .tiles
            .iter()
            .map(|name| resolve_tile_thresholds(entry, name))
            .collect();
        let mut tiles: Vec<_> = self.tiles.iter().map(|_| Diff::default()).collect();
        let mut heatmap = Vec::with_capacity(rgba.len());
        for (index, (reference, actual)) in expected
            .as_chunks::<4>()
            .0
            .iter()
            .zip(rgba.as_chunks::<4>().0)
            .enumerate()
        {
            let x = index % width;
            let y = index / width;
            let tile_index = y / TILE_HEIGHT * self.columns + x / TILE_WIDTH;
            let limit = &tile_limits[tile_index];
            let tile = &mut tiles[tile_index];
            let deltas = std::array::from_fn::<_, 4, _>(|ch| reference[ch].abs_diff(actual[ch]));
            let max = *deltas.iter().max().unwrap();
            let edge = local_range(&expected, width, x, y, limit.edge_radius) > 8;
            let flat_violation = !edge && u64::from(max) > limit.flat_max_diff;
            let edge_outlier = edge && u64::from(max) > limit.edge_tol;
            tile.maximum = tile.maximum.max(max);
            tile.flat_violations += u32::from(flat_violation);
            tile.edge_outliers += u32::from(edge_outlier);
            tile.square_error += deltas
                .iter()
                .map(|&delta| f64::from(delta).powi(2))
                .sum::<f64>();
            let scaled = max.saturating_mul(10);
            heatmap.extend(match (flat_violation, edge_outlier) {
                (true, _) => [scaled, 0, 0, 255],
                (_, true) => [scaled, scaled, 0, 255],
                _ => [scaled, scaled, scaled, 255],
            });
        }
        let tile_results: Vec<_> = tiles
            .iter()
            .zip(&tile_limits)
            .map(|(tile, limit)| tile_passes(tile, limit))
            .collect();
        if tile_results.iter().all(|&passed| passed) {
            return;
        }
        let max = tiles.iter().map(|tile| tile.maximum).max().unwrap();
        let flats: u32 = tiles.iter().map(|tile| tile.flat_violations).sum();
        let edge: u32 = tiles.iter().map(|tile| tile.edge_outliers).sum();
        let count = f64::from(u32::try_from(width * height).unwrap());
        let edge_ratio = f64::from(edge) / count;
        let psnr = psnr(tiles.iter().map(|tile| tile.square_error).sum(), count);
        let out = std::env::var_os("IMPASTO_GOLDEN_OUT")
            .or_else(|| std::env::var_os("CARGO_TARGET_DIR"))
            .map_or_else(
                || {
                    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                        .join("../../target/raster-golden-failures")
                },
                |path| {
                    let path = PathBuf::from(path);
                    if std::env::var_os("IMPASTO_GOLDEN_OUT").is_some() {
                        path
                    } else {
                        path.join("raster-golden-failures")
                    }
                },
            )
            .join(self.name);
        fs::create_dir_all(&out).unwrap();
        fs::write(out.join("expected.png"), png).unwrap();
        fs::write(out.join("actual.png"), encode(width, height, &rgba)).unwrap();
        fs::write(out.join("diff_10x.png"), encode(width, height, &heatmap)).unwrap();
        let tile_pixels = f64::from(u32::try_from(TILE_WIDTH * TILE_HEIGHT).unwrap());
        let tiles_json: Vec<_> = tiles
            .iter()
            .zip(self.tiles)
            .zip(&tile_limits)
            .zip(&tile_results)
            .enumerate()
            .map(|(i, (((tile, name), limit), &passed))| {
                let tile_psnr = golden_psnr(tile.square_error);
                json!({
                    "row": i / self.columns,
                    "col": i % self.columns,
                    "name": name,
                    "passed": passed,
                    "max_diff": tile.maximum,
                    "flat_violations": tile.flat_violations,
                    "flat_max_diff": limit.flat_max_diff,
                    "edge_outliers": tile.edge_outliers,
                    "edge_outlier_ratio": f64::from(tile.edge_outliers) / tile_pixels,
                    "psnr_db": tile_psnr.is_finite().then_some(tile_psnr),
                    "thresholds": {
                        "flat_max_diff": limit.flat_max_diff,
                        "edge_radius": limit.edge_radius,
                        "edge_tol": limit.edge_tol,
                        "edge_outlier_ratio": limit.edge_outlier_ratio,
                        "hard_max_diff": limit.hard_max_diff,
                        "psnr_db": limit.psnr_db,
                    },
                })
            })
            .collect();
        fs::write(
            out.join("report.json"),
            serde_json::to_string_pretty(&json!({
                "sheet": self.name,
                "max_diff": max,
                "flat_violations": flats,
                "edge_outlier_ratio": edge_ratio,
                "psnr_db": psnr.is_finite().then_some(psnr),
                "tiles": tiles_json,
            }))
            .unwrap()
                + "\n",
        )
        .unwrap();
        let worst = tiles_json
            .iter()
            .filter(|tile| !tile["passed"].as_bool().unwrap_or(true))
            .max_by_key(|tile| {
                (
                    tile["flat_violations"].as_u64().unwrap(),
                    tile["max_diff"].as_u64().unwrap(),
                    tile["edge_outliers"].as_u64().unwrap(),
                )
            })
            .unwrap();
        panic!(
            "{} [{}:{} {}] tile(max={}, flat={}, edge_ratio={:.5}, PSNR={:.2}) sheet(max={max}, flat={flats}, edge_ratio={edge_ratio:.5}, PSNR={psnr:.2}); {}",
            self.name,
            worst["row"],
            worst["col"],
            worst["name"],
            worst["max_diff"],
            worst["flat_violations"],
            worst["edge_outlier_ratio"].as_f64().unwrap(),
            worst["psnr_db"].as_f64().unwrap_or(f64::INFINITY),
            out.display()
        );
    }
}

#[derive(Clone, Debug, PartialEq)]
struct TileThresholds {
    flat_max_diff: u64,
    edge_radius: usize,
    edge_tol: u64,
    edge_outlier_ratio: f64,
    hard_max_diff: u64,
    psnr_db: f64,
}

fn resolve_tile_thresholds(entry: &Value, tile_name: &str) -> TileThresholds {
    let sheet_defaults = &entry["thresholds"];
    let tile_override = entry
        .get("thresholds_by_tile")
        .and_then(|map| map.get(tile_name));

    let resolve_u64 = |field: &str| {
        tile_override
            .and_then(|obj| obj.get(field))
            .and_then(Value::as_u64)
            .unwrap_or_else(|| sheet_defaults[field].as_u64().unwrap())
    };
    let resolve_f64 = |field: &str| {
        tile_override
            .and_then(|obj| obj.get(field))
            .and_then(Value::as_f64)
            .unwrap_or_else(|| sheet_defaults[field].as_f64().unwrap())
    };

    let flat_max_diff = tile_override
        .and_then(|obj| obj.get("flat_max_diff"))
        .and_then(Value::as_u64)
        .or_else(|| {
            entry
                .get("flat_max_diff_by_tile")
                .and_then(|map| map.get(tile_name))
                .and_then(Value::as_u64)
        })
        .unwrap_or_else(|| sheet_defaults["flat_max_diff"].as_u64().unwrap());

    let edge_radius = tile_override
        .and_then(|obj| obj.get("edge_radius"))
        .and_then(Value::as_u64)
        .or_else(|| sheet_defaults.get("edge_radius").and_then(Value::as_u64))
        .map_or(1, |value| usize::try_from(value).unwrap());

    TileThresholds {
        flat_max_diff,
        edge_radius,
        edge_tol: resolve_u64("edge_tol"),
        edge_outlier_ratio: resolve_f64("edge_outlier_ratio"),
        hard_max_diff: resolve_u64("hard_max_diff"),
        psnr_db: resolve_f64("psnr_db"),
    }
}

fn tile_passes(tile: &Diff, limit: &TileThresholds) -> bool {
    let tile_pixels = f64::from(u32::try_from(TILE_WIDTH * TILE_HEIGHT).unwrap());
    let edge_ratio = f64::from(tile.edge_outliers) / tile_pixels;
    let tile_psnr = golden_psnr(tile.square_error);
    tile.flat_violations == 0
        && edge_ratio <= limit.edge_outlier_ratio
        && u64::from(tile.maximum) <= limit.hard_max_diff
        && tile_psnr >= limit.psnr_db
}

#[derive(Default)]
struct Diff {
    maximum: u8,
    flat_violations: u32,
    edge_outliers: u32,
    square_error: f64,
}

fn psnr(square_error: f64, pixels: f64) -> f64 {
    if square_error == 0.0 {
        return f64::INFINITY;
    }
    10.0 * (255.0_f64.powi(2) / (square_error / (pixels * 4.0))).log10()
}

fn golden_psnr(square_error: f64) -> f64 {
    psnr(
        square_error,
        f64::from(u32::try_from(TILE_WIDTH * TILE_HEIGHT).unwrap()),
    )
}

fn local_range(pixels: &[u8], width: usize, x: usize, y: usize, radius: usize) -> u8 {
    let tile_x = x / TILE_WIDTH * TILE_WIDTH;
    let tile_y = y / TILE_HEIGHT * TILE_HEIGHT;
    let mut mins = [255; 4];
    let mut maxs = [0; 4];
    for y in y.saturating_sub(radius).max(tile_y)..=(y + radius).min(tile_y + TILE_HEIGHT - 1) {
        for x in x.saturating_sub(radius).max(tile_x)..=(x + radius).min(tile_x + TILE_WIDTH - 1) {
            let offset = (y * width + x) * 4;
            for (ch, &value) in pixels[offset..offset + 4].iter().enumerate() {
                mins[ch] = mins[ch].min(value);
                maxs[ch] = maxs[ch].max(value);
            }
        }
    }
    mins.into_iter()
        .zip(maxs)
        .map(|(min, max)| max - min)
        .max()
        .unwrap()
}

fn encode(width: usize, height: usize, rgba: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(
        &mut bytes,
        u32::try_from(width).unwrap(),
        u32::try_from(height).unwrap(),
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::High);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(rgba)
        .unwrap();
    bytes
}

pub(super) fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_tile_thresholds_falls_back_and_merges_overrides() {
        let entry = json!({
            "thresholds": {
                "flat_max_diff": 2,
                "edge_tol": 6,
                "edge_outlier_ratio": 0.001,
                "hard_max_diff": 16,
                "psnr_db": 42.0
            },
            "flat_max_diff_by_tile": {
                "legacy_blur": 4
            },
            "thresholds_by_tile": {
                "font_sizes": {
                    "edge_radius": 2,
                    "edge_tol": 32,
                    "edge_outlier_ratio": 0.07,
                    "hard_max_diff": 192,
                    "psnr_db": 22.0
                }
            }
        });

        assert_eq!(
            resolve_tile_thresholds(&entry, "rect_strokes"),
            TileThresholds {
                flat_max_diff: 2,
                edge_radius: 1,
                edge_tol: 6,
                edge_outlier_ratio: 0.001,
                hard_max_diff: 16,
                psnr_db: 42.0,
            }
        );

        assert_eq!(
            resolve_tile_thresholds(&entry, "legacy_blur"),
            TileThresholds {
                flat_max_diff: 4,
                edge_radius: 1,
                edge_tol: 6,
                edge_outlier_ratio: 0.001,
                hard_max_diff: 16,
                psnr_db: 42.0,
            }
        );

        assert_eq!(
            resolve_tile_thresholds(&entry, "font_sizes"),
            TileThresholds {
                flat_max_diff: 2,
                edge_radius: 2,
                edge_tol: 32,
                edge_outlier_ratio: 0.07,
                hard_max_diff: 192,
                psnr_db: 22.0,
            }
        );
    }

    #[test]
    fn tile_passes_enforces_strict_non_text_and_catches_text_regressions() {
        let strict = TileThresholds {
            flat_max_diff: 2,
            edge_radius: 1,
            edge_tol: 6,
            edge_outlier_ratio: 0.001,
            hard_max_diff: 16,
            psnr_db: 42.0,
        };
        assert!(tile_passes(&Diff::default(), &strict));
        assert!(!tile_passes(
            &Diff {
                maximum: 17,
                flat_violations: 0,
                edge_outliers: 0,
                square_error: 289.0,
            },
            &strict,
        ));
        assert!(!tile_passes(
            &Diff {
                maximum: 3,
                flat_violations: 1,
                edge_outliers: 0,
                square_error: 9.0,
            },
            &strict,
        ));

        let text = TileThresholds {
            flat_max_diff: 2,
            edge_radius: 2,
            edge_tol: 32,
            edge_outlier_ratio: 0.07,
            hard_max_diff: 192,
            psnr_db: 22.0,
        };
        // Cross-platform rasterizer variance within tolerances passes.
        assert!(tile_passes(
            &Diff {
                maximum: 166,
                flat_violations: 0,
                edge_outliers: 656,
                square_error: 11_300_000.0,
            },
            &text,
        ));
        // Missing/blank text causes high edge outlier ratio and low PSNR, failing even with text bounds.
        assert!(!tile_passes(
            &Diff {
                maximum: 216,
                flat_violations: 0,
                edge_outliers: 2434,
                square_error: 237_000_000.0,
            },
            &text,
        ));
    }
}
