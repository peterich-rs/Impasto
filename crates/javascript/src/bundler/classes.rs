//! Build-time checks of Tailwind classes: the static parts of `class` and
//! `classList` attributes are parsed with the core's own parser and theme,
//! and unknown classes are reported with their source position.

use std::{cell::Cell, collections::HashMap, sync::LazyLock};

use impasto::style::tailwind::{Tailwind, Theme, parse};
use oxc::{
    ast::ast::{
        Expression, JSXAttribute, JSXAttributeItem, JSXAttributeName, JSXAttributeValue,
        JSXElementName, JSXOpeningElement, ObjectPropertyKind, Program, PropertyKey,
    },
    ast_visit::{Visit, walk},
    semantic::Scoping,
    syntax::scope::{ScopeFlags, ScopeId},
};

use crate::bundler::jsx::{Compiled, imported_primitives};

static DEFAULT_THEME: LazyLock<Theme> =
    LazyLock::new(|| Tailwind::with_default_tokens().theme().clone());

/// One unknown class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnknownClass {
    /// 1-based line and column.
    pub(crate) line: usize,
    pub(crate) column: usize,
    pub(crate) class: String,
}

/// The unknown classes in `source`'s JSX.
pub(crate) fn check(
    program: &Program<'_>,
    scoping: &Scoping,
    source: &str,
    theme: Option<&Theme>,
) -> Vec<UnknownClass> {
    let mut v = Checker {
        source,
        scoping,
        theme: theme.unwrap_or(&DEFAULT_THEME),
        scopes: Vec::new(),
        primitives: imported_primitives(program),
        found: Vec::new(),
    };
    v.visit_program(program);
    v.found
}

struct Checker<'s> {
    source: &'s str,
    scoping: &'s Scoping,
    theme: &'s Theme,
    scopes: Vec<ScopeId>,
    primitives: HashMap<String, Compiled>,
    found: Vec<UnknownClass>,
}

impl Checker<'_> {
    fn is_root_binding(&self, name: &str) -> bool {
        let scope = self
            .scopes
            .last()
            .copied()
            .unwrap_or_else(|| self.scoping.root_scope_id());
        self.scoping
            .find_binding(scope, name.into())
            .is_some_and(|symbol| {
                self.scoping.symbol_scope_id(symbol) == self.scoping.root_scope_id()
            })
    }

    /// Checks the classes of the string at byte `offset` of the source.
    fn classes(&mut self, classes: &str, offset: u32) {
        let list = parse(self.theme, classes);
        let mut unknown = list.unknown().iter().peekable();
        let mut start = offset as usize;
        for part in classes.split_inclusive(|ch: char| ch.is_ascii_whitespace()) {
            let offset = start;
            start += part.len();
            let token = part.trim_ascii_end();
            if unknown.next_if(|class| class.as_ref() == token).is_none() {
                continue;
            }
            let before = self.source.get(..offset).unwrap_or_default();
            let line = before.bytes().filter(|&byte| byte == b'\n').count() + 1;
            let column = before
                .rsplit('\n')
                .next()
                .map_or(1, |line| line.chars().count() + 1);
            self.found.push(UnknownClass {
                line,
                column,
                class: token.to_owned(),
            });
        }
    }

    /// Strings an expression can evaluate to statically: literals, both
    /// sides of conditionals and `&&` / `||`, the parts of templates.
    fn expression(&mut self, e: &Expression<'_>) {
        match e.get_inner_expression() {
            Expression::StringLiteral(s) => self.classes(&s.value, s.span.start + 1),
            Expression::TemplateLiteral(t) => {
                let last = t.quasis.len().saturating_sub(1);
                for (i, q) in t.quasis.iter().enumerate() {
                    // A class touching an interpolation is only part of a
                    // name (`bg-${color}-500`): skip it.
                    let raw: &str = &q.value.raw;
                    let mut start = 0;
                    let mut end = raw.len();
                    if i > 0 && !raw.starts_with(char::is_whitespace) {
                        start = raw.find(char::is_whitespace).unwrap_or(raw.len());
                    }
                    if i < last && !raw.ends_with(char::is_whitespace) {
                        end = raw.rfind(char::is_whitespace).unwrap_or(0);
                    }
                    if start < end {
                        self.classes(
                            &raw[start..end],
                            q.span
                                .start
                                .saturating_add(u32::try_from(start).unwrap_or(u32::MAX)),
                        );
                    }
                }
                for e in &t.expressions {
                    self.expression(e);
                }
            }
            Expression::ConditionalExpression(c) => {
                self.expression(&c.consequent);
                self.expression(&c.alternate);
            }
            Expression::LogicalExpression(l) => {
                self.expression(&l.left);
                self.expression(&l.right);
            }
            _ => {}
        }
    }

    fn attribute(&mut self, attr: &JSXAttribute<'_>) {
        let JSXAttributeName::Identifier(name) = &attr.name else {
            return;
        };
        match (name.name.as_str(), &attr.value) {
            ("class", Some(JSXAttributeValue::StringLiteral(s))) => {
                self.classes(&s.value, s.span.start + 1);
            }
            ("class", Some(JSXAttributeValue::ExpressionContainer(c))) => {
                if let Some(e) = c.expression.as_expression() {
                    self.expression(e);
                }
            }
            ("classList", Some(JSXAttributeValue::ExpressionContainer(c))) => {
                if let Some(Expression::ObjectExpression(o)) = c
                    .expression
                    .as_expression()
                    .map(Expression::get_inner_expression)
                {
                    for p in &o.properties {
                        if let ObjectPropertyKind::ObjectProperty(p) = p {
                            match &p.key {
                                PropertyKey::StringLiteral(s) => {
                                    self.classes(&s.value, s.span.start + 1)
                                }
                                PropertyKey::StaticIdentifier(i) => {
                                    self.classes(&i.name, i.span.start)
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

impl<'a> Visit<'a> for Checker<'_> {
    fn enter_scope(&mut self, _flags: ScopeFlags, scope_id: &Cell<Option<ScopeId>>) {
        match scope_id.get().or_else(|| self.scopes.last().copied()) {
            Some(id) => self.scopes.push(id),
            None => self.scopes.push(self.scoping.root_scope_id()),
        }
    }

    fn leave_scope(&mut self) {
        self.scopes.pop();
    }

    fn visit_jsx_opening_element(&mut self, element: &JSXOpeningElement<'a>) {
        if let JSXElementName::IdentifierReference(name) = &element.name
            && self.is_root_binding(name.name.as_str())
            && self.primitives.contains_key(name.name.as_str())
        {
            for item in &element.attributes {
                if let JSXAttributeItem::Attribute(attr) = item {
                    self.attribute(attr);
                }
            }
        }
        walk::walk_jsx_opening_element(self, element);
    }
}
