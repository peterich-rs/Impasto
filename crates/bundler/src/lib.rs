//! Impasto TSX compilation and application linking.

use std::path::Path;

use oxc::{
    allocator::Allocator,
    codegen::{Codegen, CodegenOptions},
    diagnostics::OxcDiagnostic,
    parser::Parser,
    semantic::SemanticBuilder,
    span::SourceType,
    transformer::{JsxOptions, TransformOptions, Transformer, TypeScriptOptions},
};

#[cfg(feature = "bundle")]
mod assets;
#[cfg(feature = "bundle")]
pub use assets::image as image_metadata;
#[cfg(feature = "bundle")]
mod bundle;
#[cfg(feature = "bundle")]
mod function_symbols;
#[cfg(feature = "bundle")]
mod hot;
#[cfg(feature = "bundle")]
pub use function_symbols::function_symbols;
#[cfg(feature = "bundle")]
mod svg;
#[cfg(feature = "bundle")]
pub use bundle::{
    Bundle, BundleOptions, ChunkOutput, ModuleCache, NativeUse, PluginManifest, WatchLinker,
    bundle, bundle_with_cache, validate_package_imports,
};
#[cfg(feature = "bundle")]
pub use hot::{DeltaOutcome, ReloadReason, delta};

mod classes;
#[cfg(feature = "sksl")]
mod diagnostics;
mod imports;
mod jsx;
mod props;
#[cfg(all(feature = "sksl", feature = "bundle"))]
mod sksl;
#[cfg(all(feature = "sksl", feature = "bundle"))]
pub use sksl::{ShaderDeclarations, shader_declarations, shader_types};

/// JavaScript and its original source positions.
#[derive(Debug)]
pub struct CompiledModule {
    /// Transformed ES module text.
    pub code: String,
    /// Framework diagnostics that allow code generation to continue.
    pub warnings: Vec<String>,
    /// Source map from the transformed module to its input.
    pub map: oxc_sourcemap::SourceMap<'static>,
}

/// Compile a JavaScript or TypeScript module using Impasto's JSX semantics.
///
/// # Errors
///
/// Returns a source diagnostic when parsing or lowering the module fails.
pub fn compile_module(path: &Path, source: &str) -> Result<CompiledModule, String> {
    compile_module_with_theme(path, source, None)
}

/// Compile a JavaScript or TypeScript module with an explicit Tailwind [`style::tailwind::Theme`].
///
/// # Errors
///
/// Returns a source diagnostic when parsing or lowering the module fails.
pub fn compile_module_with_theme(
    path: &Path,
    source: &str,
    theme: Option<&style::tailwind::Theme>,
) -> Result<CompiledModule, String> {
    let source_type = SourceType::from_path(path).map_err(|error| error.to_string())?;
    compile_inner(path, source, source_type, false, None, theme).map(|(compiled, _)| compiled)
}

#[cfg(feature = "bundle")]
type HotMetadata = hot::ComponentModule;
#[cfg(not(feature = "bundle"))]
type HotMetadata = ();

fn compile_inner(
    path: &Path,
    source: &str,
    source_type: SourceType,
    hot: bool,
    meta_path: Option<&str>,
    theme: Option<&style::tailwind::Theme>,
) -> Result<(CompiledModule, HotMetadata), String> {
    let diagnostic = |error: OxcDiagnostic| {
        format!(
            "{}\n{}",
            path.display(),
            error.render_with_source_code(source.to_owned())
        )
    };
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, source_type).parse();
    if let Some(error) = parsed.diagnostics.into_iter().next() {
        return Err(diagnostic(error));
    }
    if let Some(module) = parsed
        .module_record
        .requested_modules
        .keys()
        .find(|module| imports::removed_package(module.as_str()))
    {
        return Err(diagnostic(OxcDiagnostic::error(imports::removed_message(
            module.as_str(),
        ))));
    }
    let mut program = parsed.program;
    let semantic = SemanticBuilder::new()
        .with_enum_eval(true)
        .with_build_nodes(source_type.is_jsx() || hot || source.contains("await"))
        .build(&program);
    if let Some(error) = semantic.diagnostics.into_iter().next() {
        return Err(diagnostic(error));
    }
    let mut warnings: Vec<_> = props::check(&program, &semantic.semantic)
        .into_iter()
        .map(diagnostic)
        .collect();
    if source_type.is_jsx() {
        warnings.extend(
            classes::check(&program, semantic.semantic.scoping(), source, theme)
                .into_iter()
                .map(|class| {
                    format!(
                        "{}:{}:{}: unknown Tailwind class `{}`",
                        path.display(),
                        class.line,
                        class.column,
                        class.class
                    )
                }),
        );
    }
    #[cfg(feature = "bundle")]
    let metadata = if hot {
        hot::components(&program, source, &semantic.semantic)
    } else {
        HotMetadata::default()
    };
    #[cfg(not(feature = "bundle"))]
    let metadata = ();
    let options = TransformOptions {
        jsx: JsxOptions::disable(),
        typescript: TypeScriptOptions {
            only_remove_type_imports: true,
            ..TypeScriptOptions::default()
        },
        ..TransformOptions::default()
    };
    let transformed = Transformer::new(&allocator, path, &options)
        .build_with_scoping(semantic.semantic.into_scoping(), &mut program);
    if let Some(error) = transformed.diagnostics.into_iter().next() {
        return Err(diagnostic(error));
    }
    #[cfg(feature = "sksl")]
    diagnostics::check_shaders(&program, &transformed.scoping).map_err(diagnostic)?;
    let scoping = transformed.scoping;
    #[cfg(feature = "bundle")]
    let scoping = if hot {
        metadata.instrument(&allocator, &path.to_string_lossy(), &mut program)?;
        SemanticBuilder::new()
            .build(&program)
            .semantic
            .into_scoping()
    } else {
        scoping
    };
    jsx::transform(&allocator, &mut program, &scoping, source, None, meta_path)
        .map_err(|error| format!("{}\n{error}", path.display()))?;
    let semantic = SemanticBuilder::new().build(&program);
    let scoping = semantic.semantic.into_scoping();
    if let Some(error) = imports::check_named_imports(&program, &scoping) {
        return Err(diagnostic(error));
    }
    if source_type.is_typescript() || source_type.is_jsx() {
        imports::elide_unused_imports(&mut program, &scoping, source_type.is_typescript());
    }
    let output = Codegen::new()
        .with_options(CodegenOptions {
            source_map_path: Some(path.to_path_buf()),
            ..CodegenOptions::default()
        })
        .build(&program);
    let map = output
        .map
        .ok_or_else(|| format!("{}: missing source map", path.display()))?;
    Ok((
        CompiledModule {
            code: output.code,
            warnings,
            map: map.into_owned(),
        },
        metadata,
    ))
}

/// Compile browser-provided TSX to JavaScript and its source map as JSON.
///
/// # Errors
///
/// Reports any parsing or JSX lowering diagnostic returned by the compiler.
#[cfg(all(feature = "wasm", target_arch = "wasm32"))]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn compile_tsx(filename: &str, source: &str) -> Result<String, String> {
    let compiled = compile_module(Path::new(filename), source)?;
    Ok(serde_json::json!({
        "code": compiled.code,
        "warnings": compiled.warnings,
        "map": compiled.map.to_json_string(),
    })
    .to_string())
}

/// TypeScript's primitive type for a JavaScript build-time literal.
pub fn define_type(source: &str) -> &'static str {
    use oxc::{ast::ast::Expression, syntax::operator::UnaryOperator};
    let allocator = Allocator::default();
    let Ok(expression) = Parser::new(&allocator, source, SourceType::mjs()).parse_expression()
    else {
        return "unknown";
    };
    match expression.get_inner_expression() {
        Expression::StringLiteral(_) => "string",
        Expression::TemplateLiteral(template) if template.expressions.is_empty() => "string",
        Expression::BooleanLiteral(_) => "boolean",
        Expression::NullLiteral(_) => "null",
        Expression::NumericLiteral(number) if number.value.is_finite() => "number",
        Expression::UnaryExpression(unary)
            if matches!(
                unary.operator,
                UnaryOperator::UnaryPlus | UnaryOperator::UnaryNegation
            ) && matches!(&unary.argument, Expression::NumericLiteral(number) if number.value.is_finite()) =>
        {
            "number"
        }
        _ => "unknown",
    }
}
