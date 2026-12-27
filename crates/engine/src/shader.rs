//! Pure-Rust SkSL contract validation and uniform reflection shared by bundler and raster.

use std::collections::HashSet;
use std::fmt;

/// Reserved uniform name for the element's logical dimensions `(width, height)`.
pub const BUILTIN_RESOLUTION: &str = "iResolution";
/// Reserved uniform name for elapsed shader time in seconds.
pub const BUILTIN_TIME: &str = "iTime";
/// Reserved child shader name for sampling the behind-layer backdrop.
pub const BUILTIN_BACKDROP: &str = "iBackdrop";
/// Maximum length of an SkSL program accepted by the linker and player.
pub const MAX_SHADER_SOURCE_BYTES: usize = 64 * 1024;
/// Maximum length of a packed shader uniform buffer.
pub const MAX_SHADER_UNIFORM_BYTES: usize = 32 * size_of::<f32>();

const MAX_SHADER_TEXTURES: usize = 4;

/// A runtime effect failed contract validation or uniform reflection.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ShaderError {
    Budget {
        resource: &'static str,
        limit: usize,
    },
    Syntax(String),
    MissingEntryPoint,
    EntryPointSignature,
    DuplicateUniform(String),
    UnsupportedUniform(String),
    ReservedUniformType {
        name: String,
        expected: &'static str,
    },
    UniformsTooLarge {
        bytes: u32,
        limit: usize,
    },
    TooManyTextures {
        count: usize,
        limit: usize,
    },
}

impl fmt::Display for ShaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Budget { resource, .. } => {
                write!(f, "runtime effect exceeds its {resource} budget")
            }
            Self::Syntax(detail) => f.write_str(detail),
            Self::MissingEntryPoint => f.write_str("missing main(float2)"),
            Self::EntryPointSignature => {
                f.write_str("expected half4 main(float2 coord) or vec4 main(vec2 coord)")
            }
            Self::DuplicateUniform(name) => write!(f, "duplicate uniform {name}"),
            Self::UnsupportedUniform(name) => {
                write!(
                    f,
                    "uniform {name} must be float/half, float2..4/vec2..4/half2..4, or shader"
                )
            }
            Self::ReservedUniformType { name, expected } => {
                write!(f, "built-in uniform {name} must have type {expected}")
            }
            Self::UniformsTooLarge { bytes, limit } => {
                write!(
                    f,
                    "uniforms use {bytes} bytes, exceeding the {limit}-byte limit"
                )
            }
            Self::TooManyTextures { count, limit } => {
                write!(
                    f,
                    "effect declares {count} shader children, exceeding the {limit}-child limit"
                )
            }
        }
    }
}

impl std::error::Error for ShaderError {}

/// One reflected user uniform field in a shader's packed f32 uniform region.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UniformField {
    pub name: String,
    /// First f32 slot index in the packed uniform buffer.
    pub index: u32,
    /// Number of consecutive f32 components.
    pub components: u32,
}

/// Reflected contract of a validated SkSL runtime effect.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EffectContract {
    pub fields: Vec<UniformField>,
    pub has_resolution: bool,
    pub uses_time: bool,
    pub reads_backdrop: bool,
    pub texture_children: Vec<String>,
}

/// Validates and reflects the full Impasto drawing contract of an SkSL runtime effect.
///
/// # Errors
///
/// Reports budget violations, syntax errors, invalid built-in uniform types,
/// unsupported user uniform types, excessive uniform bytes, excessive shader children,
/// or missing/invalid `main` entry point.
pub fn reflect_effect(
    source: &str,
    source_limit: usize,
    uniform_limit: Option<usize>,
) -> Result<EffectContract, ShaderError> {
    parse_contract(source, source_limit, uniform_limit)
}

/// Validates an SkSL runtime effect against the Impasto drawing contract.
///
/// # Errors
///
/// Reports budget violations, syntax errors, invalid built-in uniform types,
/// unsupported user uniform types, or missing/invalid `main` entry point.
pub fn validate_effect(source: &str, byte_budget: usize) -> Result<(), ShaderError> {
    reflect_effect(source, byte_budget, None).map(|_| ())
}

/// Reflects user float uniforms from an SkSL shader in declaration order.
///
/// # Errors
///
/// Reports contract violations or uniform layouts exceeding `uniform_limit` bytes.
pub fn uniform_fields(
    source: &str,
    source_limit: usize,
    uniform_limit: usize,
) -> Result<Vec<UniformField>, ShaderError> {
    reflect_effect(source, source_limit, Some(uniform_limit)).map(|contract| contract.fields)
}

fn parse_contract(
    source: &str,
    byte_budget: usize,
    uniform_limit: Option<usize>,
) -> Result<EffectContract, ShaderError> {
    if source.trim().is_empty() || source.len() > byte_budget {
        return Err(ShaderError::Budget {
            resource: "byte",
            limit: byte_budget,
        });
    }

    let stripped = strip_comments(source)?;
    let tokens = tokenize(&stripped)?;

    let mut seen_uniforms = HashSet::new();
    let mut contract = EffectContract::default();
    let mut slot_cursor: u32 = 0;
    let mut total_children: usize = 0;
    let mut found_main_name = false;
    let mut found_valid_main = false;

    let mut i = 0;
    let mut brace_depth = 0usize;
    let mut paren_depth = 0usize;

    while i < tokens.len() {
        let tok = &tokens[i];
        match tok.as_str() {
            "{" => {
                brace_depth += 1;
                i += 1;
                continue;
            }
            "}" => {
                brace_depth = brace_depth.saturating_sub(1);
                i += 1;
                continue;
            }
            "(" => {
                paren_depth += 1;
                i += 1;
                continue;
            }
            ")" => {
                paren_depth = paren_depth.saturating_sub(1);
                i += 1;
                continue;
            }
            _ => {}
        }

        if brace_depth == 0 && paren_depth == 0 {
            // Skip optional `layout(...)` qualifiers before a uniform declaration.
            if tok == "layout" && tokens.get(i + 1).is_some_and(|t| t == "(") {
                i = skip_parens(&tokens, i + 1);
                continue;
            }

            if tok == "uniform" {
                i = parse_uniform_decl(
                    &tokens,
                    i + 1,
                    &mut seen_uniforms,
                    &mut contract,
                    &mut slot_cursor,
                    &mut total_children,
                )?;
                continue;
            }

            // Detect top-level function `RET main(...)`
            if is_ident(tok)
                && tokens.get(i + 1).is_some_and(|t| t == "main")
                && tokens.get(i + 2).is_some_and(|t| t == "(")
            {
                found_main_name = true;
                if !is_return_vec4(tok) {
                    return Err(ShaderError::EntryPointSignature);
                }
                let close = skip_parens(&tokens, i + 2);
                let params = &tokens[i + 3..close.saturating_sub(1)];
                if !is_main_params(params) {
                    return Err(ShaderError::EntryPointSignature);
                }
                if tokens.get(close).is_some_and(|t| t == "{") {
                    found_valid_main = true;
                } else {
                    return Err(ShaderError::EntryPointSignature);
                }
                i = close;
                continue;
            }
        }

        i += 1;
    }

    if !found_main_name {
        return Err(ShaderError::MissingEntryPoint);
    }
    if !found_valid_main {
        return Err(ShaderError::EntryPointSignature);
    }

    if total_children > MAX_SHADER_TEXTURES {
        return Err(ShaderError::TooManyTextures {
            count: total_children,
            limit: MAX_SHADER_TEXTURES,
        });
    }

    if let Some(limit) = uniform_limit {
        let bytes = slot_cursor.saturating_mul(4);
        if bytes as usize > limit {
            return Err(ShaderError::UniformsTooLarge { bytes, limit });
        }
    }

    Ok(contract)
}

fn parse_uniform_decl(
    tokens: &[String],
    mut i: usize,
    seen_uniforms: &mut HashSet<String>,
    contract: &mut EffectContract,
    slot_cursor: &mut u32,
    total_children: &mut usize,
) -> Result<usize, ShaderError> {
    let Some(ty) = tokens.get(i) else {
        return Err(ShaderError::Syntax(
            "incomplete uniform declaration".to_owned(),
        ));
    };
    if !is_ident(ty) {
        return Err(ShaderError::Syntax(format!(
            "expected uniform type, found `{ty}`"
        )));
    }
    i += 1;

    // Parse comma-separated uniform names until `;`.
    let mut expect_name = true;
    while i < tokens.len() {
        let tok = &tokens[i];
        if tok == ";" {
            if expect_name {
                return Err(ShaderError::Syntax(
                    "expected uniform name before `;`".to_owned(),
                ));
            }
            return Ok(i + 1);
        }
        if tok == "," {
            if expect_name {
                return Err(ShaderError::Syntax("unexpected `,` in uniform".to_owned()));
            }
            expect_name = true;
            i += 1;
            continue;
        }
        if !expect_name {
            if tok == "[" {
                return Err(ShaderError::Syntax(
                    "uniform arrays are not supported in Impasto shader contracts".to_owned(),
                ));
            }
            return Err(ShaderError::Syntax(format!(
                "expected `;` or `,` in uniform declaration, found `{tok}`"
            )));
        }

        if !is_ident(tok) {
            return Err(ShaderError::Syntax(format!(
                "expected uniform identifier, found `{tok}`"
            )));
        }
        let name = tok.clone();
        if !seen_uniforms.insert(name.clone()) {
            return Err(ShaderError::DuplicateUniform(name));
        }

        if tokens.get(i + 1).is_some_and(|next| next == "[") {
            return Err(ShaderError::UnsupportedUniform(name));
        }

        match name.as_str() {
            BUILTIN_RESOLUTION => {
                if float_components(ty) != Some(2) {
                    return Err(ShaderError::ReservedUniformType {
                        name,
                        expected: "float2",
                    });
                }
                contract.has_resolution = true;
            }
            BUILTIN_TIME => {
                if float_components(ty) != Some(1) {
                    return Err(ShaderError::ReservedUniformType {
                        name,
                        expected: "float",
                    });
                }
                contract.uses_time = true;
            }
            BUILTIN_BACKDROP => {
                if ty != "shader" {
                    return Err(ShaderError::ReservedUniformType {
                        name,
                        expected: "shader",
                    });
                }
                contract.reads_backdrop = true;
                *total_children += 1;
            }
            _ if ty == "shader" => {
                contract.texture_children.push(name);
                *total_children += 1;
            }
            _ => {
                let Some(components) = float_components(ty) else {
                    return Err(ShaderError::UnsupportedUniform(name));
                };
                contract.fields.push(UniformField {
                    name,
                    index: *slot_cursor,
                    components,
                });
                *slot_cursor = slot_cursor.saturating_add(components);
            }
        }

        expect_name = false;
        i += 1;
    }

    Err(ShaderError::Syntax(
        "unterminated uniform declaration (missing `;`)".to_owned(),
    ))
}

fn float_components(ty: &str) -> Option<u32> {
    match ty {
        "float" | "half" => Some(1),
        "float2" | "vec2" | "half2" => Some(2),
        "float3" | "vec3" | "half3" => Some(3),
        "float4" | "vec4" | "half4" => Some(4),
        _ => None,
    }
}

fn is_return_vec4(ty: &str) -> bool {
    matches!(ty, "half4" | "float4" | "vec4")
}

fn is_main_params(params: &[String]) -> bool {
    params.len() == 2 && matches!(params[0].as_str(), "float2" | "vec2") && is_ident(&params[1])
}

fn is_ident(tok: &str) -> bool {
    let mut chars = tok.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn skip_parens(tokens: &[String], open_idx: usize) -> usize {
    let mut depth = 0usize;
    let mut i = open_idx;
    while i < tokens.len() {
        if tokens[i] == "(" {
            depth += 1;
        } else if tokens[i] == ")" {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return i + 1;
            }
        }
        i += 1;
    }
    tokens.len()
}

fn strip_comments(source: &str) -> Result<String, ShaderError> {
    let mut out = String::with_capacity(source.len());
    let bytes = source.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            out.push(' ');
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            let mut closed = false;
            while i + 1 < bytes.len() {
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err(ShaderError::Syntax(
                    "unterminated block comment in SkSL".to_owned(),
                ));
            }
            out.push(' ');
            continue;
        }
        let ch = source[i..]
            .chars()
            .next()
            .ok_or_else(|| ShaderError::Syntax("invalid UTF-8".to_owned()))?;
        out.push(ch);
        i += ch.len_utf8();
    }
    Ok(out)
}

fn tokenize(source: &str) -> Result<Vec<String>, ShaderError> {
    let mut tokens = Vec::new();
    let mut brace_depth = 0i32;
    let mut paren_depth = 0i32;
    let chars: Vec<char> = source.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            tokens.push(chars[start..i].iter().collect());
            continue;
        }
        if c.is_ascii_digit() {
            let start = i;
            i += 1;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || chars[i] == '.' || chars[i] == '_')
            {
                i += 1;
            }
            tokens.push(chars[start..i].iter().collect());
            continue;
        }
        match c {
            '{' => brace_depth += 1,
            '}' => {
                brace_depth -= 1;
                if brace_depth < 0 {
                    return Err(ShaderError::Syntax("unmatched `}`".to_owned()));
                }
            }
            '(' => paren_depth += 1,
            ')' => {
                paren_depth -= 1;
                if paren_depth < 0 {
                    return Err(ShaderError::Syntax("unmatched `)`".to_owned()));
                }
            }
            _ => {}
        }
        tokens.push(c.to_string());
        i += 1;
    }

    if brace_depth != 0 {
        return Err(ShaderError::Syntax("unclosed `{`".to_owned()));
    }
    if paren_depth != 0 {
        return Err(ShaderError::Syntax("unclosed `(`".to_owned()));
    }

    Ok(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation_reports_distinct_source_errors() {
        assert_eq!(
            validate_effect(" ", 0),
            Err(ShaderError::Budget {
                resource: "byte",
                limit: 0
            })
        );
        assert!(matches!(
            validate_effect("half4 main(float2 p) {", 4096),
            Err(ShaderError::Syntax(_))
        ));
        assert_eq!(
            validate_effect("half4 helper() { return half4(1.0); }", 4096),
            Err(ShaderError::MissingEntryPoint)
        );
        assert_eq!(
            validate_effect("half4 main() { return half4(1.0); }", 4096),
            Err(ShaderError::EntryPointSignature)
        );
    }

    #[test]
    fn reflect_effect_ignores_comments_and_prefixed_identifiers() {
        let source = "// iBackdrop iTime\nuniform float iBackdropOffset;\nhalf4 main(float2 coord) { return half4(iBackdropOffset); }";
        let contract = reflect_effect(source, 4096, Some(128)).unwrap();
        assert!(!contract.reads_backdrop);
        assert!(!contract.uses_time);
        assert!(!contract.has_resolution);
        assert!(contract.texture_children.is_empty());
        assert_eq!(
            contract.fields,
            vec![UniformField {
                name: "iBackdropOffset".to_owned(),
                index: 0,
                components: 1,
            }]
        );
    }

    #[test]
    fn reflects_user_uniforms_and_ignores_builtins() {
        let source = r#"
            // Built-ins in arbitrary positions
            uniform float2 iResolution;
            uniform float iTime;
            uniform shader iBackdrop;
            layout(color) uniform float4 tint;
            uniform float radius, gain;
            uniform vec3 accent;
            uniform shader overlayTex;

            half4 main(float2 coord) {
                return iBackdrop.eval(coord) * half4(tint);
            }
        "#;
        let contract = reflect_effect(source, 4096, Some(128)).unwrap();
        assert!(contract.has_resolution);
        assert!(contract.uses_time);
        assert!(contract.reads_backdrop);
        assert_eq!(contract.texture_children, vec!["overlayTex".to_owned()]);
        let fields = uniform_fields(source, 4096, 128).unwrap();
        assert_eq!(fields, contract.fields);
        assert_eq!(
            fields,
            vec![
                UniformField {
                    name: "tint".to_owned(),
                    index: 0,
                    components: 4,
                },
                UniformField {
                    name: "radius".to_owned(),
                    index: 4,
                    components: 1,
                },
                UniformField {
                    name: "gain".to_owned(),
                    index: 5,
                    components: 1,
                },
                UniformField {
                    name: "accent".to_owned(),
                    index: 6,
                    components: 3,
                },
            ]
        );
    }

    #[test]
    fn rejects_invalid_builtin_or_unsupported_uniforms() {
        let bad_res = "
            uniform float3 iResolution;
            half4 main(float2 coord) { return half4(1.0); }
        ";
        assert_eq!(
            uniform_fields(bad_res, 4096, 128).unwrap_err(),
            ShaderError::ReservedUniformType {
                name: "iResolution".to_owned(),
                expected: "float2"
            }
        );

        let bad_int = "
            uniform int count;
            half4 main(float2 coord) { return half4(1.0); }
        ";
        let err = uniform_fields(bad_int, 4096, 128).unwrap_err();
        assert_eq!(err, ShaderError::UnsupportedUniform("count".to_owned()));
    }

    #[test]
    fn rejects_excessive_uniforms_and_textures() {
        let too_large = "
            uniform float4 a;
            uniform float4 b;
            half4 main(float2 coord) { return half4(1.0); }
        ";
        assert_eq!(
            uniform_fields(too_large, 4096, 16).unwrap_err(),
            ShaderError::UniformsTooLarge {
                bytes: 32,
                limit: 16
            }
        );

        let too_many_tex = "
            uniform shader iBackdrop;
            uniform shader t1;
            uniform shader t2;
            uniform shader t3;
            uniform shader t4;
            half4 main(float2 coord) { return half4(1.0); }
        ";
        assert_eq!(
            uniform_fields(too_many_tex, 4096, 128).unwrap_err(),
            ShaderError::TooManyTextures { count: 5, limit: 4 }
        );
    }
}
