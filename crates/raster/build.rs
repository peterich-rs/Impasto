#[path = "build_native.rs"]
mod native;
use std::env;
use std::fmt::Write;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io;
use std::path::PathBuf;

const VIEW: &str = include_str!("../shader/wgsl/view.wgsl");
const CLIP: &str = include_str!("../shader/wgsl/clip.wgsl");
const COLOR: &str = include_str!("../shader/wgsl/color_precision.wgsl");
const GRADIENT: &str = include_str!("src/pipelines/gradient.wgsl");
const TEXT: &str = include_str!("src/pipelines/text.wgsl");
const IMAGE: &str = include_str!("src/pipelines/image.wgsl");
const BLUR: &str = include_str!("src/pipelines/blur.wgsl");

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=src/pipelines");
    println!("cargo:rerun-if-changed=../shader/wgsl");
    let output = env::var_os("OUT_DIR").ok_or_else(|| io::Error::other("missing OUT_DIR"))?;
    let output = PathBuf::from(output);
    let target = native::Target::detect();
    let mut hash = std::hash::DefaultHasher::new();
    let mut declarations = String::new();
    for (name, variants) in [
        ("UI", 4),
        ("TEXT", 4),
        ("IMAGE", 2),
        ("EXTERNAL_IMAGE", 2),
        ("BLUR", 4),
        ("INLINE_IMAGE", 1),
        ("COMPUTE_BLUR", 4),
        ("UPLOAD", 1),
    ] {
        writeln!(
            declarations,
            "pub(crate) const {name}_SOURCES: [Builtin; {variants}] = ["
        )?;
        for variant in 0..variants {
            let source = assemble(name, variant);
            let module = naga::front::wgsl::parse_str(&source).map_err(|error| {
                io::Error::other(format!(
                    "{name} variant {variant}: {}",
                    error.emit_to_string(&source)
                ))
            })?;
            let info = naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .map_err(|error| {
                io::Error::other(format!(
                    "{name} variant {variant}: {}",
                    error.emit_to_string(&source)
                ))
            })?;
            let (artifact, bytes) = target.emit(
                &output.join(format!("{name}_{variant}")),
                name,
                variant,
                &module,
                &info,
            )?;
            bytes.hash(&mut hash);
            source.hash(&mut hash);
            writeln!(
                declarations,
                "Builtin {{ wgsl: {source:?}, native: {artifact}, entries: &["
            )?;
            for ep in &module.entry_points {
                let [x, y, z] = ep.workgroup_size;
                writeln!(
                    declarations,
                    "wgpu::PassthroughShaderEntryPoint {{ name: std::borrow::Cow::Borrowed({:?}), workgroup_size: ({x},{y},{z}) }},",
                    ep.name
                )?;
            }
            writeln!(declarations, "] }},")?;
        }
        writeln!(declarations, "];")?;
    }
    writeln!(
        declarations,
        "pub(crate) const SHADER_ABI_HASH: u64 = {};",
        hash.finish()
    )?;
    let mut pipeline_hash = std::hash::DefaultHasher::new();
    for path in ["src/pipelines/descriptor.rs", "src/pipelines/mod.rs"] {
        println!("cargo:rerun-if-changed={path}");
        fs::read_to_string(path)?.hash(&mut pipeline_hash);
    }
    writeln!(
        declarations,
        "pub(crate) const PIPELINE_ABI_HASH: u64 = {};",
        pipeline_hash.finish()
    )?;
    fs::write(output.join("pipeline_sources.rs"), declarations)?;
    Ok(())
}

fn assemble(name: &str, variant: usize) -> String {
    if name == "UPLOAD" {
        return concat!(
            include_str!("src/pipelines/upload.wgsl"),
            "\n",
            include_str!("src/pipelines/upload_render.wgsl")
        )
        .to_owned();
    }
    if name == "COMPUTE_BLUR" {
        let mut source = include_str!("src/pipelines/compute_blur.wgsl").to_owned();
        if variant & 2 != 0 {
            source = source.replace("rgba16float, write", "rgba8unorm, write");
        }
        if variant & 1 != 0 {
            source = format!(
                "enable f16;\n{}",
                source.replace(
                    "alias TilePixel = vec4<f32>;",
                    "alias TilePixel = vec4<f16>;"
                )
            );
        }
        return source;
    }
    if name == "INLINE_IMAGE" {
        return include_str!("src/pipelines/inline_image.wgsl").to_owned();
    }
    let reduced = if variant & 1 != 0 {
        "enable f16;\nalias ReducedColor = vec4<f16>;\nalias ReducedScalar = f16;"
    } else {
        "alias ReducedColor = vec4<f32>;\nalias ReducedScalar = f32;"
    };
    let source = match name {
        "UI" => concat!(
            include_str!("src/pipelines/ui.wgsl"),
            include_str!("src/pipelines/stroke.wgsl"),
        )
        .to_owned(),
        "TEXT" => TEXT.to_owned(),
        "IMAGE" => IMAGE.to_owned(),
        "EXTERNAL_IMAGE" => {
            let vertex = IMAGE
                .split_once("fn fs_main_impl")
                .map_or(IMAGE, |(vertex, _)| vertex);
            format!(
                "{vertex}{}",
                include_str!("src/pipelines/external_image.wgsl")
            )
        }
        "BLUR" if variant & 2 != 0 => {
            BLUR.replace("@group(0) @binding(1) var<uniform>", "var<immediate>")
        }
        _ => BLUR.to_owned(),
    };
    let clip = if name == "BLUR" { "" } else { CLIP };
    let (gradient, paints) = if matches!(name, "UI" | "TEXT") {
        let storage = if variant & 2 != 0 {
            "@group(0) @binding(2) var<storage, read> paint: array<PaintExtra>;"
        } else {
            "@group(0) @binding(2) var<uniform> paint: array<PaintExtra, 128>;"
        };
        (GRADIENT, storage)
    } else {
        ("", "")
    };
    format!("{reduced}\n{COLOR}\n{VIEW}\n{source}\n{clip}\n{gradient}\n{paints}")
}
