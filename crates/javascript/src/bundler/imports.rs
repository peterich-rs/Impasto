/// The first named import or re-export of a native module that it does not
/// export: `import { createNativeValue } from "impasto"` bundles fine and only
/// fails when the app runs, so it is reported with its place in the source.
/// Only imported names the code uses as values count (`scoping` is the
/// program's, TypeScript compiled or not): the declarations also name types,
/// which need no `type`. A re-export is always a use: TypeScript keeps one
/// not marked `type`, which fails when the app runs if it names a type.
pub(crate) fn check_named_imports(
    program: &oxc::ast::ast::Program<'_>,
    scoping: &oxc::semantic::Scoping,
) -> Option<oxc::diagnostics::OxcDiagnostic> {
    use oxc::{
        ast::ast::{ImportDeclarationSpecifier, Statement},
        diagnostics::OxcDiagnostic,
        span::GetSpan,
    };
    let missing = |module: &str, exports: &[&str], name: &str, span, reexport: bool| {
        let error =
            OxcDiagnostic::error(format!("`{module}` has no export `{name}`")).with_label(span);
        if let Some(target_module) = crate::api::module_of(name).filter(|target| *target != module)
        {
            error.with_help(format!("`{name}` is exported from `{target_module}`"))
        } else if let Some(near) = closest_name(name, exports) {
            error.with_help(format!("did you mean `{near}`?"))
        } else if reexport {
            error.with_help(format!("if `{name}` is a type, write `export type`"))
        } else {
            error
        }
    };
    for statement in &program.body {
        match statement {
            Statement::ImportDeclaration(import) => {
                let module = import.source.value.as_str();
                let (true, Some(exports), Some(specifiers)) = (
                    !import.import_kind.is_type(),
                    crate::api::exports(module),
                    &import.specifiers,
                ) else {
                    continue;
                };
                for specifier in specifiers {
                    let (name, span, local) = match specifier {
                        ImportDeclarationSpecifier::ImportSpecifier(s)
                            if !s.import_kind.is_type() =>
                        {
                            (s.imported.name(), s.imported.span(), &s.local)
                        }
                        ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => {
                            ("default".into(), s.span, &s.local)
                        }
                        _ => continue,
                    };
                    let used = local
                        .symbol_id
                        .get()
                        .is_none_or(|id| scoping.get_resolved_references(id).any(|r| !r.is_type()));
                    if !used || exports.contains(&name.as_str()) {
                        continue;
                    }
                    return Some(missing(module, exports, &name, span, false));
                }
            }
            Statement::ExportFromDeclaration(export) => {
                let module = export.source.value.as_str();
                let (true, Some(exports)) =
                    (!export.export_kind.is_type(), crate::api::exports(module))
                else {
                    continue;
                };
                for s in &export.specifiers {
                    let name = s.local.name();
                    if s.export_kind.is_type() || exports.contains(&name.as_str()) {
                        continue;
                    }
                    return Some(missing(module, exports, &name, s.local.span(), true));
                }
            }
            _ => {}
        }
    }
    None
}

/// The name in `names` closest to `name` (a typo or a rename), if any is
/// close enough to suggest.
fn closest_name<'a>(name: &str, names: &'a [&'a str]) -> Option<&'a str> {
    let name = name.to_lowercase();
    let limit = (name.chars().count() / 3).clamp(1, 3);
    names
        .iter()
        .map(|n| (edit_distance(&name, &n.to_lowercase()), n))
        .filter(|(d, _)| *d <= limit)
        .min_by_key(|(d, _)| *d)
        .map(|(_, n)| *n)
}

/// Edit distance where swapping two neighbouring characters counts as one
/// edit, like an insertion, deletion or substitution (the optimal string
/// alignment distance): swapped letters are among the most common typos.
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    // The rows for `a[..i - 1]`, `a[..i]` and `a[..=i]`.
    let mut before: Vec<usize> = vec![0; b.len() + 1];
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut row: Vec<usize> = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let mut d = (previous[j] + usize::from(ca != cb))
                .min(previous[j + 1] + 1)
                .min(row[j] + 1);
            if i > 0 && j > 0 && *ca == b[j - 1] && a[i - 1] == *cb {
                d = d.min(before[j - 1] + 1);
            }
            row[j + 1] = d;
        }
        std::mem::swap(&mut before, &mut previous);
        std::mem::swap(&mut previous, &mut row);
    }
    previous[b.len()]
}

/// TypeScript's import elision, once the JSX is compiled (a primitive's
/// tag made in place no longer references its import): import specifiers
/// nothing references go (an import of types only, without `type`, or of a
/// primitive only its tags use), and declarations left without any.
/// `scoping` is the program's.
pub(crate) fn elide_unused_imports(
    program: &mut oxc::ast::ast::Program<'_>,
    scoping: &oxc::semantic::Scoping,
    is_typescript: bool,
) {
    use oxc::ast::ast::{ImportDeclarationSpecifier as S, Statement};
    let used = |local: &oxc::ast::ast::BindingIdentifier<'_>| {
        local
            .symbol_id
            .get()
            .is_none_or(|id| !scoping.get_resolved_reference_ids(id).is_empty())
    };
    program.body.retain_mut(|statement| {
        let Statement::ImportDeclaration(import) = statement else {
            return true;
        };
        let Some(specifiers) = &mut import.specifiers else {
            // `import "x"`: for its effects.
            return true;
        };
        if specifiers.is_empty() {
            return true;
        }
        specifiers.retain(|s| match s {
            S::ImportSpecifier(s) => used(&s.local),
            S::ImportDefaultSpecifier(s) => used(&s.local),
            S::ImportNamespaceSpecifier(s) => used(&s.local),
        });
        if !specifiers.is_empty() {
            return true;
        }
        if is_typescript || crate::api::exports(import.source.value.as_str()).is_some() {
            return false;
        }
        import.specifiers = None;
        true
    });
}

pub(crate) fn removed_package(name: &str) -> bool {
    name == "solid-js"
        || name.starts_with("solid-js/")
        || name.starts_with("@solidjs/")
        || name.strip_prefix("@impasto/").is_some_and(|suffix| {
            matches!(
                suffix.split('/').next(),
                Some(
                    "app"
                        | "solid-ui"
                        | "solid-router"
                        | "form"
                        | "i18n"
                        | "reactive"
                        | "solid-renderer"
                )
            )
        })
}

pub(crate) fn removed_message(name: &str) -> String {
    format!(r#"Module {name:?} has been removed. Import from "impasto" instead."#)
}
