use naga::{
    Module,
    back::{msl, spv},
    valid::ModuleInfo,
};
use std::{env, fs, io, path::Path, process::Command};

pub enum Target {
    Metal {
        sdk: &'static str,
        min_version: String,
        compiler: bool,
    },
    Vulkan,
    Other,
}

fn xcrun(sdk: &str) -> Command {
    let mut cmd = Command::new("xcrun");
    cmd.args(["-sdk", sdk]);
    cmd
}

impl Target {
    pub fn detect() -> Self {
        let os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
        let (sdk, prefix, variable, default) = match os.as_str() {
            "macos" => (
                "macosx",
                "-mmacosx-version-min=",
                "MACOSX_DEPLOYMENT_TARGET",
                "11.0",
            ),
            "ios"
                if env::var("CARGO_CFG_TARGET_ABI").as_deref() == Ok("sim")
                    || env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64") =>
            {
                (
                    "iphonesimulator",
                    "-mios-simulator-version-min=",
                    "IPHONEOS_DEPLOYMENT_TARGET",
                    "14.0",
                )
            }
            "ios" => (
                "iphoneos",
                "-mios-version-min=",
                "IPHONEOS_DEPLOYMENT_TARGET",
                "14.0",
            ),
            "linux" | "android" | "windows" => return Self::Vulkan,
            _ => return Self::Other,
        };
        println!("cargo:rerun-if-env-changed={variable}");
        let compiler = xcrun(sdk)
            .args(["metal", "--version"])
            .output()
            .is_ok_and(|o| o.status.success());
        Self::Metal {
            sdk,
            min_version: format!(
                "{prefix}{}",
                env::var(variable).unwrap_or_else(|_| default.to_owned())
            ),
            compiler,
        }
    }

    pub fn emit(
        &self,
        path: &Path,
        name: &str,
        variant: usize,
        module: &Module,
        info: &ModuleInfo,
    ) -> Result<(String, Vec<u8>), Box<dyn std::error::Error>> {
        match self {
            Self::Vulkan => {
                // wgpu-hal already flips Y with a negative Vulkan viewport.
                let options = spv::Options {
                    lang_version: (1, 3),
                    flags: spv::WriterFlags::empty(),
                    zero_initialize_workgroup_memory: spv::ZeroInitializeWorkgroupMemoryMode::None,
                    force_loop_bounding: false,
                    ..Default::default()
                };
                let words = spv::write_vec(module, info, &options, None)?;
                let file = path.with_extension("spv");
                fs::write(
                    &file,
                    words
                        .into_iter()
                        .flat_map(u32::to_le_bytes)
                        .collect::<Vec<_>>(),
                )?;
                if env::var("PROFILE").as_deref() == Ok("release") {
                    let optimized = path.with_extension("opt.spv");
                    if Command::new("spirv-opt")
                        .args(["-O", "--target-env=vulkan1.1"])
                        .arg(&file)
                        .arg("-o")
                        .arg(&optimized)
                        .status()
                        .is_ok_and(|s| s.success())
                    {
                        fs::copy(optimized, &file)?;
                    }
                }
                let bytes = fs::read(&file)?;
                Ok((
                    format!("Native::Spirv(&shader_load::Words(*include_bytes!({file:?})).0)"),
                    bytes,
                ))
            }
            Self::Metal {
                sdk,
                min_version,
                compiler,
            } => {
                let immediate = name == "BLUR" && variant & 2 != 0;
                let mut options = msl::Options {
                    lang_version: (2, 3),
                    fake_missing_bindings: false,
                    zero_initialize_workgroup_memory: false,
                    force_loop_bounding: false,
                    ..Default::default()
                };
                for ep in &module.entry_points {
                    options
                        .per_entry_point_map
                        .insert(ep.name.clone(), resources(name, &ep.name, immediate));
                }
                let (mut source, translation) = msl::write_string(
                    module,
                    info,
                    &options,
                    &msl::PipelineOptions {
                        vertex_pulling_transform: false,
                        ..Default::default()
                    },
                )?;
                for (ep, emitted) in module
                    .entry_points
                    .iter()
                    .zip(translation.entry_point_names)
                {
                    if ep.name != emitted? {
                        return Err(
                            io::Error::other(format!("Metal entry renamed: {}", ep.name)).into(),
                        );
                    }
                }
                if name == "COMPUTE_BLUR" {
                    source = static_workgroup(&source)?;
                }
                let metal = path.with_extension("metal");
                fs::write(&metal, source.as_bytes())?;
                if !compiler {
                    return Ok((
                        format!("Native::Msl(include_str!({metal:?}))"),
                        source.into_bytes(),
                    ));
                }
                let air = path.with_extension("air");
                let lib = path.with_extension("metallib");
                if !xcrun(sdk)
                    .args([
                        "metal",
                        "-c",
                        "-O2",
                        if *sdk == "macosx" {
                            "-std=macos-metal2.3"
                        } else {
                            "-std=ios-metal2.3"
                        },
                    ])
                    .arg(min_version)
                    .arg(&metal)
                    .arg("-o")
                    .arg(&air)
                    .status()?
                    .success()
                    || !xcrun(sdk)
                        .arg("metallib")
                        .arg(&air)
                        .arg("-o")
                        .arg(&lib)
                        .status()?
                        .success()
                {
                    return Err(io::Error::other(format!(
                        "Metal compilation failed for {name} variant {variant}"
                    ))
                    .into());
                }
                Ok((
                    format!("Native::Metal(include_bytes!({lib:?}))"),
                    fs::read(lib)?,
                ))
            }
            Self::Other => Ok(("Native::None".into(), Vec::new())),
        }
    }
}

// Entries follow the same group and binding order as the explicit pipeline layouts.
// A dash denotes an unused binding number, e.g. effect values start at binding 3.
fn resources(name: &str, entry: &str, immediate: bool) -> msl::EntryPointResources {
    let globals = if immediate { "b" } else { "bb" };
    let groups: &[&str] = match name {
        "UI" if entry.contains("solid") => &["b", "ts"],
        "UI" => &["bbb", "ts"],
        "TEXT" if entry == "vs_mask" || entry == "fs_mask" => &["b", "tts", "ts"],
        "TEXT" => &["bbb", "tts", "ts"],
        "IMAGE" => &["b", "ts", "ts"],
        "EXTERNAL_IMAGE" => &["b", "tstb", "ts"],
        "BLUR" if entry == "fs_color_filter" => &[globals, "ts", "---b"],
        "BLUR" => &[globals, "ts", "tst", "---b"],
        "COMPUTE_BLUR" => &["twb"],
        "UPLOAD" => &["ts"],
        "INLINE_IMAGE" => &["b"],
        _ => unreachable!(),
    };
    let mut result = msl::EntryPointResources {
        immediates_buffer: immediate.then_some(0),
        ..Default::default()
    };
    let (mut b, mut t, mut s) = (u8::from(immediate), 0, 0);
    for (group, slots) in (0..).zip(groups) {
        for (binding, kind) in (0..).zip(slots.bytes()) {
            let mut target = msl::BindTarget::default();
            match kind {
                b'b' => {
                    target.buffer = Some(b);
                    b += 1;
                }
                b't' | b'w' => {
                    target.texture = Some(t);
                    target.mutable = kind == b'w';
                    t += 1;
                }
                b's' => {
                    target.sampler = Some(msl::BindSamplerTarget::Resource(s));
                    s += 1;
                }
                _ => continue,
            }
            result
                .resources
                .insert(naga::ResourceBinding { group, binding }, target);
        }
    }
    result.sizes_buffer = Some(b);
    result
}

// Metal passthrough does not set dynamic threadgroup memory lengths. Move
// Naga's two sized workgroup references into each kernel as static arrays.
fn static_workgroup(msl: &str) -> io::Result<String> {
    let mut out = String::new();
    let mut parts = msl.split("kernel void ");
    out.push_str(parts.next().unwrap_or_default());
    for kernel in parts {
        let (sig, body) = kernel
            .split_once(") {")
            .ok_or_else(|| io::Error::other("missing Metal kernel signature"))?;
        let (name, args) = sig
            .split_once('(')
            .ok_or_else(|| io::Error::other("missing Metal kernel parameters"))?;
        let (local, args): (Vec<_>, Vec<_>) = args
            .split(',')
            .partition(|arg| arg.trim_start().starts_with("threadgroup "));
        if local.len() != 2 {
            return Err(io::Error::other(format!("unexpected workgroup ABI: {sig}")));
        }
        out.push_str(&format!("kernel void {name}({}) {{\n", args.join(",")));
        for param in local {
            let decl = param.split("[[").next().unwrap_or(param).replace('&', " ");
            out.push_str(decl.trim());
            out.push_str(";\n");
        }
        out.push_str(body);
    }
    Ok(out)
}
