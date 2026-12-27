//! Compiled Skia `RuntimeEffect` caching, uniform reflection, and failure diagnostics.

use crate::scene::{ShaderProgram, ShaderProgramId};
use skia_safe::RuntimeEffect;
use skia_safe::runtime_effect::{ChildType, uniform};

use crate::raster::lru::IndexedLru;

pub(crate) use crate::shader::{BUILTIN_BACKDROP, BUILTIN_RESOLUTION, BUILTIN_TIME};

/// Reflects `(reads_backdrop, uses_time)` from the canonical `impasto-shader` parser instead of
/// substring sniffing on raw SkSL source.
pub(crate) fn shader_effect_flags(program: &ShaderProgram) -> (bool, bool) {
    match crate::shader::reflect_effect(
        program.source.as_ref(),
        crate::scene::MAX_SHADER_SOURCE_BYTES,
        Some(crate::scene::MAX_SHADER_UNIFORM_BYTES),
    ) {
        Ok(contract) => (
            contract.reads_backdrop,
            program.animated || contract.uses_time,
        ),
        Err(_) => (false, program.animated),
    }
}

/// A shader rejected before it can affect the enclosing frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectFailure {
    pub shader: ShaderProgramId,
    pub reason: String,
}

#[derive(Clone, Debug)]
pub(crate) struct UserUniformSlot {
    pub(crate) name: String,
    pub(crate) slot: usize,
    pub(crate) components: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct CompiledEffect {
    pub(crate) effect: RuntimeEffect,
    pub(crate) has_resolution: bool,
    pub(crate) uses_time: bool,
    pub(crate) reads_backdrop: bool,
    pub(crate) user_uniforms: Vec<UserUniformSlot>,
    pub(crate) texture_children: Vec<String>,
}

enum CachedEffect {
    Compiled(CompiledEffect),
    Failed(String),
}

const MAX_CACHED_EFFECTS: usize = 64;

pub(crate) struct RuntimeEffectCache {
    entries: IndexedLru<ShaderProgramId, CachedEffect>,
}

impl Default for RuntimeEffectCache {
    fn default() -> Self {
        Self {
            entries: IndexedLru::new(MAX_CACHED_EFFECTS, usize::MAX),
        }
    }
}

impl RuntimeEffectCache {
    pub(crate) fn get_or_compile(
        &mut self,
        program: &ShaderProgram,
    ) -> Result<&CompiledEffect, &str> {
        if !self.entries.contains_key(&program.id) {
            let compiled = match compile_program(program.source.as_ref()) {
                Ok(compiled) => CachedEffect::Compiled(compiled),
                Err(reason) => CachedEffect::Failed(reason),
            };
            let _ = self.entries.insert(program.id, compiled, 1, |_, _| {});
        }
        match self.entries.get(&program.id) {
            Some(CachedEffect::Compiled(compiled)) => Ok(compiled),
            Some(CachedEffect::Failed(reason)) => Err(reason.as_str()),
            None => Err("runtime effect cache rejected compiled shader"),
        }
    }

    pub(crate) fn trim(&mut self) {
        self.entries
            .retain(|_, entry| matches!(entry, CachedEffect::Compiled(_)));
    }
}

fn compile_program(source: &str) -> Result<CompiledEffect, String> {
    let effect = RuntimeEffect::make_for_shader(source, None)?;

    let mut has_resolution = false;
    let mut uses_time = false;
    let mut user_uniforms = Vec::new();
    let mut slot_cursor = 0usize;

    for u in effect.uniforms() {
        let name = u.name();
        if u.is_array() {
            return Err(format!("uniform array `{name}` is not supported"));
        }
        match name {
            BUILTIN_RESOLUTION => {
                if u.ty() != uniform::Type::Float2 {
                    return Err(format!("built-in `{BUILTIN_RESOLUTION}` must be float2"));
                }
                has_resolution = true;
            }
            BUILTIN_TIME => {
                if u.ty() != uniform::Type::Float {
                    return Err(format!("built-in `{BUILTIN_TIME}` must be float"));
                }
                uses_time = true;
            }
            _ => {
                let components = match u.ty() {
                    uniform::Type::Float => 1,
                    uniform::Type::Float2 => 2,
                    uniform::Type::Float3 => 3,
                    uniform::Type::Float4 => 4,
                    _ => {
                        return Err(format!(
                            "uniform `{name}` must be float, float2, float3, or float4"
                        ));
                    }
                };
                if slot_cursor + components
                    > crate::scene::MAX_SHADER_UNIFORM_BYTES / size_of::<f32>()
                {
                    return Err(format!(
                        "uniform `{name}` exceeds the {}-byte uniform budget",
                        crate::scene::MAX_SHADER_UNIFORM_BYTES
                    ));
                }
                user_uniforms.push(UserUniformSlot {
                    name: name.to_owned(),
                    slot: slot_cursor,
                    components,
                });
                slot_cursor += components;
            }
        }
    }

    let mut reads_backdrop = false;
    let mut texture_children = Vec::new();
    for child in effect.children() {
        let name = child.name();
        if child.ty() != ChildType::Shader {
            return Err(format!(
                "child `{name}` must be declared as `uniform shader`"
            ));
        }
        if name == BUILTIN_BACKDROP {
            reads_backdrop = true;
        } else {
            texture_children.push(name.to_owned());
        }
    }

    Ok(CompiledEffect {
        effect,
        has_resolution,
        uses_time,
        reads_backdrop,
        user_uniforms,
        texture_children,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn shader_effect_flags_ignores_comments_and_prefixed_uniform_names() {
        let program = ShaderProgram {
            id: ShaderProgramId(1),
            source: Arc::from(
                "// iBackdrop iTime\nuniform float iBackdropOffset;\nhalf4 main(float2 coord) { return half4(iBackdropOffset); }",
            ),
            animated: false,
        };
        assert_eq!(shader_effect_flags(&program), (false, false));
        let compiled = compile_program(program.source.as_ref()).unwrap();
        assert!(!compiled.reads_backdrop);
        assert!(!compiled.uses_time);
    }

    #[test]
    fn skia_retains_unused_declared_uniforms_in_declaration_order() {
        let sksl = r#"
            uniform float first_used;
            uniform float middle_unused;
            uniform float2 pair_unused;
            uniform float last_used;
            half4 main(float2 coord) {
                return half4(first_used, last_used, 0.0, 1.0);
            }
        "#;
        let compiled = compile_program(sksl).unwrap();
        let slots: Vec<(&str, usize, usize)> = compiled
            .user_uniforms
            .iter()
            .map(|u| (u.name.as_str(), u.slot, u.components))
            .collect();
        assert_eq!(
            slots,
            vec![
                ("first_used", 0, 1),
                ("middle_unused", 1, 1),
                ("pair_unused", 2, 2),
                ("last_used", 4, 1),
            ]
        );
    }
}
