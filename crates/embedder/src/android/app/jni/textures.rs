//! External and hardware texture JNI entrypoints.

use std::sync::Arc;

use jni::EnvUnowned;
use jni::objects::{JObject, JString};
use jni::sys::{jboolean, jint, jlong};

use super::{java_string, jni_guard, with_env};
use crate::android::app::{hardware_frame, host};

fn valid_texture_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeSupportsHardwareTextures<'local>(
    _env: EnvUnowned<'local>,
    _class: JObject<'local>,
    handle: jlong,
) -> jboolean {
    jni_guard(|| {
        host(handle).is_some_and(|host| {
            host.bridge
                .hardware_buffers
                .load(std::sync::atomic::Ordering::Acquire)
        })
    })
}

fn texture_geometry(bits: jint, aspect: f32) -> Option<crate::plugin::FrameGeometry> {
    let geometry = crate::plugin::FrameGeometry {
        transform: crate::plugin::SurfaceTransform::from_bits(u32::try_from(bits).ok()?)?,
        pixel_aspect_ratio: aspect,
    };
    geometry.is_valid().then_some(geometry)
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeTextureGeometry<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    handle: jlong,
    name: JString<'local>,
    bits: jint,
    aspect: f32,
) {
    with_env(&mut env, |env| {
        if let (Some(host), Some(name), Some(geometry)) = (
            host(handle),
            java_string(env, &name)?.filter(|s| valid_texture_name(s)),
            texture_geometry(bits, aspect),
        ) {
            host.link
                .post(crate::PlatformCommand::ExternalTextureGeometry {
                    source: format!("external:{name}"),
                    geometry,
                });
        }
        Ok(())
    });
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeTextureRejected<'local>(
    _env: EnvUnowned<'local>,
    _class: JObject<'local>,
    handle: jlong,
) {
    jni_guard(|| {
        if let Some(host) = host(handle) {
            host.link
                .post(crate::PlatformCommand::ExternalTextureRejected);
        }
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeHardwareTexture<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    handle: jlong,
    name: JString<'local>,
    width: jint,
    height: jint,
    image: JObject<'local>,
    bits: jint,
    aspect: f32,
) -> jboolean {
    with_env(&mut env, |env| {
        let Some(host) = host(handle) else {
            return Ok(false);
        };
        let Some(name) = java_string(env, &name)?.filter(|name| valid_texture_name(name)) else {
            return Ok(false);
        };
        let (Ok(width), Ok(height)) = (u32::try_from(width), u32::try_from(height)) else {
            return Ok(false);
        };
        let Some(geometry) = texture_geometry(bits, aspect) else {
            return Ok(false);
        };
        if image.is_null() || !(1..=4096).contains(&width) || !(1..=4096).contains(&height) {
            return Ok(false);
        }
        let frame = Arc::new(hardware_frame::HardwareFrame::new(
            env.get_java_vm()?,
            env.new_global_ref(&image)?,
            crate::types::PixelSize::new(width, height),
        ));
        host.link.post(crate::PlatformCommand::ExternalGpuTexture {
            source: format!("external:{name}"),
            frame: Some(Box::new(move |raster| {
                Some(frame.image(raster)?.with_geometry(geometry))
            })),
        });
        Ok(true)
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeExternalTexture<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    handle: jlong,
    name: JString<'local>,
    width: jint,
    height: jint,
    bytes: jni::objects::JByteArray<'local>,
    bits: jint,
    aspect: f32,
) {
    with_env(&mut env, |env| {
        let Some(host) = host(handle) else {
            return Ok(());
        };
        let Some(name) = java_string(env, &name)? else {
            return Ok(());
        };
        if !valid_texture_name(&name) {
            return Ok(());
        }
        let frame = if bytes.is_null() {
            None
        } else {
            let (Ok(width), Ok(height)) = (u32::try_from(width), u32::try_from(height)) else {
                return Ok(());
            };
            let count = u64::from(width) * u64::from(height);
            if !(1..=2_073_600).contains(&count) || bytes.len(env)? as u64 != count * 4 {
                return Ok(());
            }
            let Some(geometry) = texture_geometry(bits, aspect) else {
                return Ok(());
            };
            Some(crate::ExternalFrame {
                geometry,
                cpu_readback: true,
                size: [width, height],
                pixels: env.convert_byte_array(&bytes)?,
            })
        };
        host.link.post(crate::PlatformCommand::ExternalTexture {
            source: format!("external:{name}"),
            frame,
        });
        Ok(())
    });
}
