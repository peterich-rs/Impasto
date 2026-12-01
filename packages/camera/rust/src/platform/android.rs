use crate::CameraError;
use impasto::{PluginContext, os::android::ContextExt as _};
use jni::{
    Env, EnvUnowned, JValue, NativeMethod, jni_sig, jni_str,
    objects::{JByteArray, JClass, JObject},
    sys::{jfloat, jint, jlong, jstring},
};
use std::ffi::c_void;

pub async fn bind(context: &PluginContext) -> Result<(), CameraError> {
    let platform = context
        .android()
        .ok_or_else(|| CameraError::new("host-unavailable", "Camera host unavailable"))?;
    platform
        .with_view(context.runtime(), move |env, view| {
            let class = camera_class(env, view)?;
            // SAFETY: the class declares these exact static JNI signatures.
            unsafe {
                env.register_native_methods(
                    &class,
                    &[
                        NativeMethod::from_raw_parts(
                            jni_str!("scan"),
                            jni_str!("(II[B)Ljava/lang/String;"),
                            scan as *mut c_void,
                        ),
                        NativeMethod::from_raw_parts(
                            jni_str!("metrics"),
                            jni_str!("(JIIFFF)V"),
                            metrics as *mut c_void,
                        ),
                    ],
                )?;
            }
            Ok(())
        })
        .await
        .map_err(|e| CameraError::new("schedule", e))?
        .map_err(|e| CameraError::new("platform", e))
}
fn camera_class<'local>(
    env: &mut Env<'local>,
    view: &JObject<'_>,
) -> jni::errors::Result<JClass<'local>> {
    let context = env
        .call_method(
            view,
            jni_str!("getContext"),
            jni_sig!("()Landroid/content/Context;"),
            &[],
        )?
        .l()?;
    let loader = env
        .call_method(
            &context,
            jni_str!("getClassLoader"),
            jni_sig!("()Ljava/lang/ClassLoader;"),
            &[],
        )?
        .l()?;
    let name = env.new_string("dev.impasto.plugins.camera.CameraBridge")?;
    let class = env
        .call_method(
            &loader,
            jni_str!("loadClass"),
            jni_sig!("(Ljava/lang/String;)Ljava/lang/Class;"),
            &[JValue::Object(name.as_ref())],
        )?
        .l()?;
    env.cast_local::<JClass>(class)
}

extern "system" fn scan<'local>(
    mut env: EnvUnowned<'local>,
    _: JClass<'local>,
    w: jint,
    h: jint,
    plane: JByteArray<'local>,
) -> jstring {
    env.with_env(|env| {
        let size = usize::try_from(w)
            .ok()
            .and_then(|w| w.checked_mul(usize::try_from(h).ok()?));
        if size != Some(plane.len(env)?) || size.is_none_or(|n| n > 4_194_304) {
            return Ok(std::ptr::null_mut());
        }
        let bytes = env.convert_byte_array(&plane)?;
        let code = crate::scan(w as usize, h as usize, &bytes);
        code.map(|s| env.new_string(s).map(|s| s.into_raw()))
            .transpose()
            .map(|value| value.unwrap_or(std::ptr::null_mut()))
    })
    .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}
extern "system" fn metrics(
    _: EnvUnowned<'_>,
    _: JClass<'_>,
    id: jlong,
    w: jint,
    h: jint,
    min: jfloat,
    max: jfloat,
    zoom: jfloat,
) {
    if let (Ok(w), Ok(h)) = (u32::try_from(w), u32::try_from(h)) {
        crate::metrics(u64::from_ne_bytes(id.to_ne_bytes()), w, h, min, max, zoom);
    }
}
