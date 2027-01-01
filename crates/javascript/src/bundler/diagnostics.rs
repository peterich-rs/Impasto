//! Static diagnostics for effect program literals.

use std::collections::{HashMap, HashSet};

use oxc::{
    ast::ast::{
        Argument, BindingPattern, CallExpression, Declaration, Expression,
        ImportDeclarationSpecifier, Program, Statement, VariableDeclarationKind,
    },
    ast_visit::{Visit, walk},
    diagnostics::OxcDiagnostic,
    semantic::Scoping,
    span::GetSpan,
    syntax::symbol::SymbolId,
};

pub(super) fn check_shaders(program: &Program<'_>, scoping: &Scoping) -> Result<(), OxcDiagnostic> {
    let mut functions = HashSet::new();
    for statement in &program.body {
        let Statement::ImportDeclaration(import) = statement else {
            continue;
        };
        if crate::api::module_of("registerShaderProgram") != Some(import.source.value.as_str()) {
            continue;
        }
        for import in import.specifiers.iter().flatten() {
            if let ImportDeclarationSpecifier::ImportSpecifier(specifier) = import
                && specifier.imported.name() == "registerShaderProgram"
                && let Some(symbol) = specifier.local.symbol_id.get()
            {
                functions.insert(symbol);
            }
        }
    }
    if functions.is_empty() {
        return Ok(());
    }

    let mut constants = HashMap::new();
    for statement in &program.body {
        let declaration = match statement {
            Statement::VariableDeclaration(declaration) => declaration,
            Statement::ExportDeclaration(export) => {
                let Declaration::VariableDeclaration(declaration) = &export.declaration else {
                    continue;
                };
                declaration
            }
            _ => continue,
        };
        if declaration.kind != VariableDeclarationKind::Const {
            continue;
        }
        for declarator in &declaration.declarations {
            if let BindingPattern::BindingIdentifier(identifier) = &declarator.id
                && let Some(symbol) = identifier.symbol_id.get()
                && let Some(init) = &declarator.init
                && let Some(source) = shader_source(init.get_inner_expression())
            {
                constants.insert(symbol, source);
            }
        }
    }

    let mut visitor = ShaderCheck {
        functions,
        constants,
        scoping,
        error: None,
    };
    visitor.visit_program(program);
    visitor.error.map_or(Ok(()), Err)
}

struct ShaderCheck<'a, 's> {
    functions: HashSet<SymbolId>,
    constants: HashMap<SymbolId, &'a str>,
    scoping: &'s Scoping,
    error: Option<OxcDiagnostic>,
}

impl<'a> Visit<'a> for ShaderCheck<'a, '_> {
    fn visit_call_expression(&mut self, call: &CallExpression<'a>) {
        if self.error.is_some() {
            return;
        }
        if let Expression::Identifier(identifier) = call.callee.without_parentheses()
            && let Some(reference) = identifier.reference_id.get()
            && self
                .scoping
                .get_reference(reference)
                .symbol_id()
                .is_some_and(|symbol| self.functions.contains(&symbol))
            && let Some(argument) = call.arguments.get(1)
            && !matches!(argument, Argument::SpreadElement(_))
            && let Some(source) = self.source(argument.to_expression().get_inner_expression())
            && let Err(error) =
                impasto::shader::validate_effect(source, crate::api::MAX_SHADER_SOURCE_BYTES)
        {
            self.error = Some(OxcDiagnostic::error(error.to_string()).with_label(argument.span()));
            return;
        }
        walk::walk_call_expression(self, call);
    }
}

impl<'a> ShaderCheck<'a, '_> {
    fn source(&self, expression: &Expression<'a>) -> Option<&'a str> {
        if let Expression::Identifier(identifier) = expression {
            let symbol = self
                .scoping
                .get_reference(identifier.reference_id.get()?)
                .symbol_id()?;
            self.constants.get(&symbol).copied()
        } else {
            shader_source(expression)
        }
    }
}

fn shader_source<'a>(expression: &Expression<'a>) -> Option<&'a str> {
    match expression {
        Expression::StringLiteral(source) => Some(source.value.as_str()),
        Expression::TemplateLiteral(source) if source.expressions.is_empty() => source
            .quasis
            .first()?
            .value
            .cooked
            .map(|value| value.as_str()),
        _ => None,
    }
}
