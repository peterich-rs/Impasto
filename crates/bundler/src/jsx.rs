//! Impasto's JSX compiler: lowers JSX to calls of the native renderer
//! (`impasto:rt`, `crates/engine/src/js/player/vm/dom.rs`).
//!
//! **Tags** are PascalCase and name bindings by the usual scoping: every
//! tag is imported or local, except `<If when else>` and `<Each of key>`,
//! globals no binding of their name shadows. A tag naming one of the
//! [`PRIMITIVES`] imported from its module (`import { View as V } from
//! "impasto"` too) compiles to what it is: a host element made in place, the
//! renderer's list, control flow; the import is then unused and goes.
//! Every other tag is a component call. Lowercase tags are errors naming
//! the import to write (TypeScript checks a lowercase tag against one
//! global type per name, so generic and local components would lose their
//! types). Props keep their camelCase names.
//!
//! **Host elements** become one function that makes the element, its props
//! and its host children, and returns it. Static values are set once
//! (`prop`, `append`); values that change are functions the renderer
//! follows natively (`bindProp`, `insert`). An expression changes when it
//! calls something or reads a member (outside nested functions), as in
//! Solid. Event handlers are set once when they are a function or a name,
//! else followed. Consecutive dynamic children share one `insert`, placed
//! before the next static child.
//!
//! **Components** are called (untracked) with a props object: static props
//! are values, the others getters (`get title() { return … }`), children
//! the `children` getter; spreads keep getters (`merge`).
//!
//! The code is generated as JS text with holes, parsed, and the app's own
//! expressions are moved into the holes: they keep their spans (the source
//! map points at them), generated nodes take their JSX element's.

use std::{cell::Cell, collections::HashMap};

use oxc::{
    allocator::{Allocator, CloneIn, TakeIn},
    ast::{
        ast::{
            Expression, ImportDeclarationSpecifier, JSXAttributeItem, JSXAttributeName,
            JSXAttributeValue, JSXChild, JSXElement, JSXElementName, JSXExpression, JSXFragment,
            JSXMemberExpression, JSXMemberExpressionObject, ModuleExportName, ObjectPropertyKind,
            Program, Statement,
        },
        builder::AstBuilder,
    },
    ast_visit::{Visit, VisitMut, walk_mut},
    diagnostics::OxcDiagnostic,
    parser::Parser,
    semantic::Scoping,
    span::{GetSpan, SourceType, Span},
    syntax::scope::{ScopeFlags, ScopeId},
};

/// What the tag of a primitive compiles to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Compiled {
    /// The host element of this core tag, made in place.
    Host(&'static str),
    /// The renderer's list (`impasto:rt`'s `list`).
    List,
}

/// Primitives compiled in place, identified by their native imports.
pub(crate) const PRIMITIVES: &[(&str, &str, Compiled)] = &[
    ("impasto", "View", Compiled::Host("view")),
    ("impasto", "Stack", Compiled::Host("stack")),
    ("impasto", "Text", Compiled::Host("text")),
    ("impasto", "Scroll", Compiled::Host("scroll")),
    ("impasto", "Image", Compiled::Host("image")),
    ("impasto", "Overlay", Compiled::Host("overlay")),
    ("impasto", "Input", Compiled::Host("input")),
    ("impasto", "Canvas", Compiled::Host("canvas")),
    ("impasto", "ShaderEffect", Compiled::Host("shadereffect")),
    ("impasto", "PlatformView", Compiled::Host("platformview")),
    ("impasto", "List", Compiled::List),
];

/// The control flow tags, global unless a binding of the name shadows them.
const GLOBALS: &[&str] = &["If", "Each"];

/// The renderer's functions compiled code calls (imported as `_$<name>`).
const HELPERS: &[&str] = &[
    "list",
    "element",
    "text",
    "append",
    "insert",
    "prop",
    "bindProp",
    "spread",
    "component",
    "cond",
    "each",
    "merge",
    "setup",
    "metaUrl",
    "ref",
];

/// Prefix of generated names; apps do not use it.
const HOLE: &str = "__impasto_h";

const HOST_PROP_BATCH: usize = 8;

fn export_name(n: &ModuleExportName<'_>) -> String {
    match n {
        ModuleExportName::IdentifierName(n) => n.name.to_string(),
        ModuleExportName::IdentifierReference(n) => n.name.to_string(),
        ModuleExportName::StringLiteral(n) => n.value.to_string(),
    }
}

/// The primitives `program` imports: local name -> what its tag compiles to.
pub(crate) fn imported_primitives(program: &Program<'_>) -> HashMap<String, Compiled> {
    let mut out = HashMap::new();
    for statement in &program.body {
        let Statement::ImportDeclaration(i) = statement else {
            continue;
        };
        let module = i.source.value.as_str();
        for spec in i.specifiers.iter().flatten() {
            let ImportDeclarationSpecifier::ImportSpecifier(s) = spec else {
                continue;
            };
            let imported = export_name(&s.imported);
            if let Some(&(.., compiled)) = PRIMITIVES
                .iter()
                .find(|(m, e, _)| *m == module && *e == imported)
            {
                out.insert(s.local.name.to_string(), compiled);
            }
        }
    }
    out
}

/// Compiles the JSX of `program` (TypeScript already removed; `scoping`
/// its scopes). `prologue` is JS run first (the entry's setup). Errors come
/// back rendered with a code frame of `source`.
pub(crate) fn transform<'a>(
    allocator: &'a Allocator,
    program: &mut Program<'a>,
    scoping: &Scoping,
    source: &str,
    prologue: Option<&str>,
    meta_path: Option<&str>,
) -> Result<(), String> {
    let mut compiler = Compiler {
        meta_path,
        allocator,
        scoping,
        scopes: Vec::new(),
        errors: Vec::new(),
        used: [false; HELPERS.len()],
        vars: Cell::new(0),
        primitives: imported_primitives(program),
    };
    compiler.visit_program(program);
    if let Some(err) = compiler.errors.into_iter().next() {
        return Err(err.render_with_source_code(source.to_owned()));
    }
    let mut head = String::new();
    if let Some(prologue) = prologue {
        compiler.used[helper("setup")] = true;
        head.push_str(prologue);
    }
    let imports: Vec<String> = HELPERS
        .iter()
        .zip(compiler.used)
        .filter(|(_, used)| *used)
        .map(|(name, _)| format!("{name} as _${name}"))
        .collect();
    if imports.is_empty() {
        return Ok(());
    }
    let text = format!(
        "import {{ {} }} from \"impasto:rt\";\n{head}",
        imports.join(", ")
    );
    let text = allocator.alloc_str(&text);
    let parsed = Parser::new(allocator, text, SourceType::mjs()).parse();
    if let Some(err) = parsed.diagnostics.into_iter().next() {
        return Err(format!("impasto compiler: {err}"));
    }
    let mut body = parsed.program.body;
    let mut splice = Splice {
        holes: Vec::new(),
        span: Span::default(),
    };
    for statement in body.iter_mut() {
        splice.visit_statement(statement);
    }
    let rest = program.body.take_in(&AstBuilder::new(allocator));
    body.extend(rest);
    program.body = body;
    Ok(())
}

fn helper(name: &str) -> usize {
    match HELPERS.iter().position(|h| *h == name) {
        Some(index) => index,
        None => unreachable!("unknown JSX helper {name}"),
    }
}

/// `web-view` -> `WebView`: a lowercase tag as the PascalCase name it
/// likely meant.
fn pascal(tag: &str) -> String {
    tag.split(['-', '_'])
        .map(|part| {
            let mut chars = part.chars();
            chars.next().map_or_else(String::new, |c| {
                c.to_ascii_uppercase().to_string() + chars.as_str()
            })
        })
        .collect()
}

/// The edit distance of `a` and `b`, ignoring case.
fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().map(|c| c.to_ascii_lowercase()).collect();
    let b: Vec<char> = b.chars().map(|c| c.to_ascii_lowercase()).collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let next = (prev + usize::from(ca != cb))
                .min(row[j] + 1)
                .min(row[j + 1] + 1);
            prev = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

/// A JS string literal.
fn quote(s: &str) -> String {
    serde_json::Value::String(s.to_owned()).to_string()
}

/// An object key: bare when it is an identifier, quoted otherwise.
fn key(name: &str) -> String {
    let ident = !name.is_empty()
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
    if ident { name.to_owned() } else { quote(name) }
}

/// JSX text as React and Solid render it (Babel's algorithm): lines
/// trimmed except at the text's ends, whitespace-only lines dropped, the
/// rest joined with a space; entities decoded. One line keeps its spaces
/// (`{a} {b}`).
fn clean_text(raw: &str) -> Option<String> {
    let lines: Vec<&str> = raw.split(['\n', '\r']).collect();
    let last_non_empty = lines
        .iter()
        .rposition(|l| l.contains(|c| c != ' ' && c != '\t'))
        .unwrap_or(0);
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        let line = line.replace('\t', " ");
        let mut t: &str = &line;
        if i != 0 {
            t = t.trim_start();
        }
        if i != lines.len() - 1 {
            t = t.trim_end();
        }
        if t.is_empty() {
            continue;
        }
        out.push_str(t);
        if i != last_non_empty {
            out.push(' ');
        }
    }
    (!out.is_empty()).then(|| decode_entities(&out))
}

fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        // Search the bytes rather than slice the text: byte 12 may fall
        // inside a character (`& 中文测试`). `;` is ASCII, so its index is a
        // character boundary, which the slices below rely on.
        let Some(end) = rest.bytes().take(12).position(|b| b == b';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some('\u{a0}'),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Whether cleaned JSX text is only spacing: what is left of whitespace
/// written on one line between children (`<Text>a</Text> <Text>b</Text>`).
fn is_spacing(text: &str) -> bool {
    text.trim().is_empty()
}

/// How many values `children` give (text that is not only whitespace,
/// elements, fragments and expressions).
fn child_count(children: &[JSXChild<'_>]) -> usize {
    children
        .iter()
        .filter(|c| match c {
            JSXChild::Text(t) => clean_text(&t.value).is_some(),
            JSXChild::ExpressionContainer(c) => {
                !matches!(c.expression, JSXExpression::EmptyExpression(_))
            }
            JSXChild::Element(_) | JSXChild::Fragment(_) | JSXChild::Spread(_) => true,
        })
        .count()
}

/// `e` without parentheses and TypeScript's assertions (`el!`, `el as
/// T`), which leave what it names (a ref's target) as it is.
fn without_wrappers(e: Expression<'_>) -> Expression<'_> {
    match e {
        Expression::ParenthesizedExpression(p) => without_wrappers(p.unbox().expression),
        Expression::TSNonNullExpression(t) => without_wrappers(t.unbox().expression),
        Expression::TSAsExpression(t) => without_wrappers(t.unbox().expression),
        Expression::TSSatisfiesExpression(t) => without_wrappers(t.unbox().expression),
        Expression::TSTypeAssertion(t) => without_wrappers(t.unbox().expression),
        e => e,
    }
}

/// The part of `span` (`raw`'s, the source text) without the whitespace
/// around it: what a label points at.
fn trimmed_span(span: Span, raw: &str) -> Span {
    if span.size() as usize != raw.len() {
        return span;
    }
    let lead = u32::try_from(raw.len() - raw.trim_start().len()).unwrap_or(u32::MAX);
    let trail = u32::try_from(raw.len() - raw.trim_end().len()).unwrap_or(u32::MAX);
    Span::new(span.start + lead, span.end - trail)
}

/// Whether an expression's value may change: it calls something or reads a
/// member, outside nested functions.
fn is_dynamic(e: &Expression<'_>) -> bool {
    #[derive(Default)]
    struct Find(bool);
    impl<'a> Visit<'a> for Find {
        fn visit_call_expression(&mut self, _: &oxc::ast::ast::CallExpression<'a>) {
            self.0 = true;
        }
        fn visit_new_expression(&mut self, _: &oxc::ast::ast::NewExpression<'a>) {
            self.0 = true;
        }
        fn visit_static_member_expression(
            &mut self,
            _: &oxc::ast::ast::StaticMemberExpression<'a>,
        ) {
            self.0 = true;
        }
        fn visit_computed_member_expression(
            &mut self,
            _: &oxc::ast::ast::ComputedMemberExpression<'a>,
        ) {
            self.0 = true;
        }
        fn visit_private_field_expression(
            &mut self,
            _: &oxc::ast::ast::PrivateFieldExpression<'a>,
        ) {
            self.0 = true;
        }
        fn visit_tagged_template_expression(
            &mut self,
            _: &oxc::ast::ast::TaggedTemplateExpression<'a>,
        ) {
            self.0 = true;
        }
        fn visit_function(&mut self, _: &oxc::ast::ast::Function<'a>, _: ScopeFlags) {}
        fn visit_arrow_function_expression(
            &mut self,
            _: &oxc::ast::ast::ArrowFunctionExpression<'a>,
        ) {
        }
    }
    let mut f = Find::default();
    f.visit_expression(e);
    f.0
}

fn is_function(e: &Expression<'_>) -> bool {
    matches!(
        e.without_parentheses(),
        Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_)
    )
}

/// `onPress`, `onChange`: an event handler prop.
fn is_event(name: &str) -> bool {
    name.len() > 2 && name.starts_with("on") && name.as_bytes()[2].is_ascii_uppercase()
}

/// What a tag names.
enum Tag {
    /// A host element, made in place (the core's tag).
    Host(&'static str),
    /// A component: the JS expression naming it.
    Component(String),
    If,
    Each,
}

enum HostAttr {
    Binding(String),
    Statement(String),
}

/// The holes of one generated snippet.
struct Gen<'a> {
    holes: Vec<Expression<'a>>,
}

impl<'a> Gen<'a> {
    fn hole(&mut self, e: Expression<'a>) -> String {
        self.holes.push(e);
        format!("{HOLE}{}", self.holes.len() - 1)
    }
}

/// How a child's value is written.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// Read once (in a getter, which is read again): expressions as they
    /// are.
    Getter,
    /// Kept: expressions that change become functions.
    Value,
}

struct Compiler<'a, 's> {
    allocator: &'a Allocator,
    scoping: &'s Scoping,
    scopes: Vec<ScopeId>,
    errors: Vec<OxcDiagnostic>,
    used: [bool; HELPERS.len()],
    vars: Cell<usize>,
    /// The primitives the module imports, by local name.
    primitives: HashMap<String, Compiled>,
    /// The module's path in the app: `import.meta.url` becomes its URL.
    meta_path: Option<&'s str>,
}

/// Whether `e` is `import.meta.url`.
fn is_import_meta_url(e: &Expression<'_>) -> bool {
    let Expression::StaticMemberExpression(m) = e else {
        return false;
    };
    m.property.name == "url" && matches!(&m.object, Expression::ImportMeta(_))
}

impl<'a> VisitMut<'a> for Compiler<'a, '_> {
    fn enter_scope(&mut self, _flags: ScopeFlags, scope_id: &Cell<Option<ScopeId>>) {
        match scope_id.get().or_else(|| self.scopes.last().copied()) {
            Some(id) => self.scopes.push(id),
            None => self.scopes.push(self.scoping.root_scope_id()),
        }
    }

    fn leave_scope(&mut self) {
        self.scopes.pop();
    }

    fn visit_expression(&mut self, e: &mut Expression<'a>) {
        if let Some(path) = self.meta_path
            && is_import_meta_url(e)
        {
            // The module's own URL, which the runtime knows: the bundle
            // shares one `import.meta`.
            let call = format!("{}({})", self.use_helper("metaUrl"), quote(path));
            *e = self.parse(&call, Vec::new(), e.span());
        } else if matches!(e, Expression::JSXElement(_) | Expression::JSXFragment(_)) {
            let span = e.span();
            let jsx = e.take_in(&AstBuilder::new(self.allocator));
            let mut g = Gen { holes: Vec::new() };
            let text = match jsx {
                Expression::JSXElement(el) => self.element(el.unbox(), &mut g),
                Expression::JSXFragment(f) => self.fragment(f.unbox(), &mut g),
                _ => unreachable!(),
            };
            *e = self.parse(&text, g.holes, span);
        } else {
            walk_mut::walk_expression(self, e);
        }
    }
}

impl<'a> Compiler<'a, '_> {
    fn error(&mut self, message: impl Into<String>, span: Span) {
        self.errors
            .push(OxcDiagnostic::error(message.into()).with_label(span));
    }

    fn use_helper(&mut self, name: &str) -> String {
        self.used[helper(name)] = true;
        format!("_${name}")
    }

    fn var(&self) -> String {
        let n = self.vars.get();
        self.vars.set(n + 1);
        format!("{HOLE}v{n}")
    }

    /// Whether `name` names a binding here that code may assign: not a
    /// `const`, an import or an undeclared global.
    fn assignable(&self, name: &str) -> bool {
        let scope = self
            .scopes
            .last()
            .copied()
            .unwrap_or_else(|| self.scoping.root_scope_id());
        self.scoping
            .find_binding(scope, name.into())
            .is_some_and(|symbol| {
                let flags = self.scoping.symbol_flags(symbol);
                !flags.is_const_variable() && !flags.is_import()
            })
    }

    /// The binding `name` names here, if any: (whether it is the module's
    /// own top-level binding).
    fn binding(&self, name: &str) -> Option<bool> {
        let scope = self
            .scopes
            .last()
            .copied()
            .unwrap_or_else(|| self.scoping.root_scope_id());
        let symbol = self.scoping.find_binding(scope, name.into())?;
        Some(self.scoping.symbol_scope_id(symbol) == self.scoping.root_scope_id())
    }

    fn tag(&mut self, name: &JSXElementName<'a>) -> Option<Tag> {
        match name {
            JSXElementName::Identifier(id) => {
                let tag = id.name.as_str();
                let hint = self.hint(tag);
                self.error(
                    format!("lowercase tag <{tag}>: tags are PascalCase components{hint}"),
                    id.span,
                );
                None
            }
            JSXElementName::IdentifierReference(r) => {
                let name = r.name.as_str();
                match self.binding(name) {
                    Some(true) => Some(match self.primitives.get(name) {
                        Some(Compiled::Host(core)) => Tag::Host(core),
                        Some(Compiled::List) => Tag::Component(self.use_helper("list")),
                        None => Tag::Component(name.to_owned()),
                    }),
                    Some(false) => Some(Tag::Component(name.to_owned())),
                    None => match name {
                        "If" => Some(Tag::If),
                        "Each" => Some(Tag::Each),
                        _ => {
                            let hint = match self.module_of(name) {
                                Some(module) => {
                                    format!(": add `import {{ {name} }} from \"{module}\"`")
                                }
                                None => String::new(),
                            };
                            self.error(format!("<{name}> names nothing in scope{hint}"), r.span);
                            None
                        }
                    },
                }
            }
            JSXElementName::MemberExpression(m) => Some(Tag::Component(member(m))),
            JSXElementName::NamespacedName(n) => {
                self.error("namespaced tags are not supported", n.span);
                None
            }
            JSXElementName::ThisExpression(t) => {
                self.error("`this` is not a component", t.span);
                None
            }
        }
    }

    /// What a lowercase `tag` likely meant: the closest of the globals,
    /// the bindings in scope, Impasto's primitives.
    fn hint(&self, tag: &str) -> String {
        let wanted = pascal(tag);
        let mut names: Vec<&str> = GLOBALS.to_vec();
        let mut scope = self.scopes.last().copied();
        while let Some(id) = scope {
            names.extend(
                self.scoping
                    .get_bindings(id)
                    .keys()
                    .map(|n| n.as_str())
                    .filter(|n| n.starts_with(|c: char| c.is_ascii_uppercase())),
            );
            scope = self.scoping.scope_parent_id(id);
        }
        names.extend(PRIMITIVES.iter().map(|(_, export, _)| *export));
        let best = names
            .iter()
            .find(|n| n.eq_ignore_ascii_case(&wanted))
            .or_else(|| names.iter().find(|n| n.starts_with(wanted.as_str())))
            .or_else(|| {
                names
                    .iter()
                    .map(|n| (distance(n, &wanted), n))
                    .filter(|(d, n)| *d <= 2.max(n.len() / 4))
                    .min_by_key(|(d, _)| *d)
                    .map(|(_, n)| n)
            });
        match best {
            Some(name) => format!(": write <{name}>{}", self.import_hint(name)),
            None => ": write the component's name (`<View>`, imported from \"impasto\")".to_owned(),
        }
    }

    /// `` and `import { View } from "impasto"` `` for a name not in scope that
    /// Impasto exports; nothing for one in scope or a global.
    fn import_hint(&self, name: &str) -> String {
        if self.binding(name).is_some() {
            return String::new();
        }
        if GLOBALS.contains(&name) {
            return " (a global: no import)".to_owned();
        }
        match self.module_of(name) {
            Some(module) => format!(" and `import {{ {name} }} from \"{module}\"`"),
            None => String::new(),
        }
    }

    /// The module that exports primitive `name`.
    fn module_of(&self, name: &str) -> Option<&str> {
        PRIMITIVES
            .iter()
            .find(|(_, export, _)| *export == name)
            .map(|(module, ..)| *module)
    }

    /// Parses generated code and moves the holes in.
    fn parse(&mut self, text: &str, holes: Vec<Expression<'a>>, span: Span) -> Expression<'a> {
        let text = self.allocator.alloc_str(text);
        match Parser::new(self.allocator, text, SourceType::mjs()).parse_expression() {
            Ok(mut e) => {
                let mut splice = Splice {
                    holes: holes.into_iter().map(Some).collect(),
                    span,
                };
                splice.visit_expression(&mut e);
                e
            }
            Err(errors) => {
                let detail = errors
                    .into_iter()
                    .next()
                    .map(|e| e.to_string())
                    .unwrap_or_default();
                self.error(
                    format!("impasto compiler: generated invalid code ({detail}): {text}"),
                    span,
                );
                Expression::new_null_literal(span, &AstBuilder::new(self.allocator))
            }
        }
    }

    /// An element as an expression.
    fn element(&mut self, el: JSXElement<'a>, g: &mut Gen<'a>) -> String {
        match self.tag(&el.opening_element.name) {
            Some(Tag::Host(core)) => {
                let mut body = String::new();
                let v = self.host(el, core, g, &mut body);
                format!("(() => {{ {body}return {v}; }})()")
            }
            Some(Tag::Component(callee)) => self.component(el, &callee, g),
            Some(Tag::If) => self.if_(el, g),
            Some(Tag::Each) => self.each(el, g),
            None => "undefined".to_owned(),
        }
    }

    /// A fragment: the array of its children.
    fn fragment(&mut self, f: JSXFragment<'a>, g: &mut Gen<'a>) -> String {
        let values = self.children(f.children, g, Mode::Value);
        format!("[{}]", values.join(", "))
    }

    /// An attribute's or child's expression, its own JSX compiled first.
    fn expression(&mut self, e: JSXExpression<'a>) -> Option<Expression<'a>> {
        if matches!(e, JSXExpression::EmptyExpression(_)) {
            return None;
        }
        let mut e = e.into_expression();
        self.visit_expression(&mut e);
        Some(e)
    }

    /// A host element: its statements go to `body`; returns its variable.
    fn host(
        &mut self,
        el: JSXElement<'a>,
        core: &str,
        g: &mut Gen<'a>,
        body: &mut String,
    ) -> String {
        let v = self.var();
        let element = self.use_helper("element");
        let has_children = el.children.iter().any(|c| match c {
            JSXChild::Text(t) => clean_text(&t.value).is_some(),
            JSXChild::ExpressionContainer(c) => {
                !matches!(c.expression, JSXExpression::EmptyExpression(_))
            }
            _ => true,
        });
        let opening = el.opening_element.unbox();
        let has_spread = opening
            .attributes
            .iter()
            .any(|attr| matches!(attr, JSXAttributeItem::SpreadAttribute(_)));
        let mut arguments = quote(core);
        let mut fused = 0;
        if !has_spread {
            // Keep the prefix in order. The first nonliteral can execute JS
            // and observe property writes, so all later props stay in place.
            for attr in opening.attributes.iter().take(HOST_PROP_BATCH) {
                let JSXAttributeItem::Attribute(attr) = attr else {
                    break;
                };
                let JSXAttributeName::Identifier(name) = &attr.name else {
                    break;
                };
                if matches!(name.name.as_str(), "children" | "ref") || is_event(&name.name) {
                    break;
                }
                let value = match &attr.value {
                    None => "true".to_owned(),
                    Some(JSXAttributeValue::StringLiteral(value)) => quote(&value.value),
                    Some(JSXAttributeValue::ExpressionContainer(container)) => {
                        let Some(expression) = container.expression.as_expression() else {
                            break;
                        };
                        let expression = expression.get_inner_expression();
                        match expression {
                            Expression::StringLiteral(_)
                            | Expression::BooleanLiteral(_)
                            | Expression::NumericLiteral(_)
                            | Expression::NullLiteral(_) => {
                                g.hole(expression.clone_in(self.allocator))
                            }
                            _ => break,
                        }
                    }
                    _ => break,
                };
                arguments.push_str(", ");
                arguments.push_str(&quote(&name.name));
                arguments.push_str(", ");
                arguments.push_str(&value);
                fused += 1;
            }
        }
        body.push_str(&format!("const {v} = {element}({arguments});"));
        if has_spread {
            enum HostPart {
                Explicit(Vec<String>),
                StaticSpread(String),
                DynamicSpread(String),
            }
            let mut parts: Vec<HostPart> = Vec::new();
            let mut explicit: Vec<String> = Vec::new();
            let mut any_dynamic_spread = false;
            let flush = |parts: &mut Vec<HostPart>, explicit: &mut Vec<String>| {
                if !explicit.is_empty() {
                    parts.push(HostPart::Explicit(std::mem::take(explicit)));
                }
            };
            for attr in opening.attributes {
                match attr {
                    JSXAttributeItem::Attribute(a) => {
                        let a = a.unbox();
                        let Some(name) = self.attr_name(&a.name) else {
                            continue;
                        };
                        if name == "children" && has_children {
                            continue;
                        }
                        let k = key(&name);
                        match a.value {
                            None => explicit.push(format!("{k}: true")),
                            Some(JSXAttributeValue::StringLiteral(s)) => {
                                explicit.push(format!("{k}: {}", quote(&s.value)));
                            }
                            Some(JSXAttributeValue::ExpressionContainer(c)) => {
                                if let Some(mut e) = self.expression(c.unbox().expression) {
                                    if name == "ref" {
                                        let param = self.var();
                                        match self.ref_target(e, &param, g) {
                                            Ok(statement) => {
                                                explicit.push(format!(
                                                    "ref({param}) {{ {statement} }}"
                                                ));
                                                continue;
                                            }
                                            Err(other) => e = other,
                                        }
                                    }
                                    let dynamic = name == "children"
                                        || if is_event(&name) {
                                            !is_function(&e)
                                                && !matches!(
                                                    e.without_parentheses(),
                                                    Expression::Identifier(_)
                                                )
                                        } else {
                                            is_dynamic(&e)
                                        };
                                    let hole = g.hole(e);
                                    explicit.push(if dynamic {
                                        format!("get {k}() {{ return {hole}; }}")
                                    } else {
                                        format!("{k}: {hole}")
                                    });
                                }
                            }
                            Some(JSXAttributeValue::Element(child)) => {
                                let value = self.element(child.unbox(), g);
                                if name == "children" {
                                    explicit.push(format!("get children() {{ return {value}; }}"));
                                } else {
                                    explicit.push(format!("{k}: {value}"));
                                }
                            }
                            Some(JSXAttributeValue::Fragment(f)) => {
                                let value = self.fragment(f.unbox(), g);
                                if name == "children" {
                                    explicit.push(format!("get children() {{ return {value}; }}"));
                                } else {
                                    explicit.push(format!("{k}: {value}"));
                                }
                            }
                        }
                    }
                    JSXAttributeItem::SpreadAttribute(s) => {
                        flush(&mut parts, &mut explicit);
                        let mut e = s.unbox().argument;
                        self.visit_expression(&mut e);
                        let static_object = matches!(
                            e.get_inner_expression(),
                            Expression::ObjectExpression(object)
                                if object.properties.iter().all(|property| matches!(property, ObjectPropertyKind::ObjectProperty(_)))
                        ) && !is_dynamic(&e);
                        let hole = g.hole(e);
                        if static_object {
                            parts.push(HostPart::StaticSpread(hole));
                        } else {
                            any_dynamic_spread = true;
                            parts.push(HostPart::DynamicSpread(hole));
                        }
                    }
                }
            }
            flush(&mut parts, &mut explicit);
            let spread = self.use_helper("spread");
            if parts.len() <= 1 {
                match parts.into_iter().next() {
                    Some(HostPart::DynamicSpread(only)) => {
                        body.push_str(&format!("{spread}({v}, () => ({only}), {has_children});"));
                    }
                    Some(HostPart::StaticSpread(only)) => {
                        body.push_str(&format!("{spread}({v}, {only}, {has_children});"));
                    }
                    Some(HostPart::Explicit(entries)) => {
                        let obj = format!("{{ {} }}", entries.join(", "));
                        body.push_str(&format!("{spread}({v}, {obj}, {has_children});"));
                    }
                    None => {}
                }
            } else {
                let mut refs = Vec::with_capacity(parts.len());
                for part in parts {
                    match part {
                        HostPart::Explicit(entries) => {
                            let obj = self.var();
                            body.push_str(&format!("const {obj} = {{ {} }};", entries.join(", ")));
                            refs.push(obj);
                        }
                        HostPart::StaticSpread(expr) => {
                            let obj = self.var();
                            body.push_str(&format!("const {obj} = ({expr});"));
                            refs.push(obj);
                        }
                        HostPart::DynamicSpread(expr) => refs.push(expr),
                    }
                }
                let list = format!("[{}]", refs.join(", "));
                if any_dynamic_spread {
                    body.push_str(&format!(
                        "{spread}({v}, () => {list}, {has_children}, true);"
                    ));
                } else {
                    body.push_str(&format!("{spread}({v}, {list}, {has_children}, true);"));
                }
            }
        } else {
            let mut bindings = Vec::new();
            for attr in opening.attributes.into_iter().skip(fused) {
                match attr {
                    JSXAttributeItem::Attribute(a) => {
                        let a = a.unbox();
                        let Some(name) = self.attr_name(&a.name) else {
                            continue;
                        };
                        if name == "children" && has_children {
                            continue;
                        }
                        let statement = match a.value {
                            None => self.prop(&v, &name, "true"),
                            Some(JSXAttributeValue::StringLiteral(s)) => {
                                self.prop(&v, &name, &quote(&s.value))
                            }
                            Some(JSXAttributeValue::ExpressionContainer(c)) => {
                                let Some(e) = self.expression(c.unbox().expression) else {
                                    continue;
                                };
                                match self.host_attr(&v, &name, e, g) {
                                    HostAttr::Binding(getter) => {
                                        bindings.push(format!("{}, {getter}", quote(&name)));
                                        if bindings.len() == HOST_PROP_BATCH {
                                            self.flush_host_bindings(&v, &mut bindings, body);
                                        }
                                        continue;
                                    }
                                    HostAttr::Statement(statement) => statement,
                                }
                            }
                            Some(JSXAttributeValue::Element(child)) => {
                                let value = self.element(child.unbox(), g);
                                self.prop(&v, &name, &value)
                            }
                            Some(JSXAttributeValue::Fragment(f)) => {
                                let value = self.fragment(f.unbox(), g);
                                self.prop(&v, &name, &value)
                            }
                        };
                        self.flush_host_bindings(&v, &mut bindings, body);
                        body.push_str(&statement);
                    }
                    JSXAttributeItem::SpreadAttribute(_) => unreachable!(),
                }
            }
            self.flush_host_bindings(&v, &mut bindings, body);
        }
        let shows_text = core == "text";
        if !shows_text {
            self.check_unshown_text(core, &el.children);
        }
        self.host_children(&v, el.children, shows_text, g, body);
        v
    }

    /// Text written in a host element other than `<Text>` (`<View>Hi</View>`,
    /// `<View>{"Hi"}</View>`) is never shown: an error saying where it goes.
    fn check_unshown_text(&mut self, core: &str, children: &[JSXChild<'a>]) {
        let element = PRIMITIVES
            .iter()
            .find(|(.., c)| matches!(c, Compiled::Host(t) if *t == core))
            .map_or(core, |(_, name, _)| name);
        for child in children {
            let (text, span) = match child {
                JSXChild::Text(t) => match clean_text(&t.value) {
                    Some(text) if !is_spacing(&text) => (text, trimmed_span(t.span, &t.value)),
                    _ => continue,
                },
                JSXChild::ExpressionContainer(c) => match &c.expression {
                    JSXExpression::StringLiteral(s) => (s.value.to_string(), s.span),
                    JSXExpression::NumericLiteral(n) => (n.raw_str().to_string(), n.span),
                    JSXExpression::TemplateLiteral(t) if t.expressions.is_empty() => (
                        t.quasis
                            .iter()
                            .filter_map(|q| q.value.cooked.as_deref())
                            .collect(),
                        t.span,
                    ),
                    _ => continue,
                },
                _ => continue,
            };
            let text = text.trim();
            let shown: String = text.chars().take(24).collect();
            let more = if shown.len() < text.len() { "…" } else { "" };
            self.error(
                format!(
                    "text in <{element}> is not shown: text shows in a <Text> (`<Text>{shown}{more}</Text>`)"
                ),
                span,
            );
        }
    }

    fn attr_name(&mut self, name: &JSXAttributeName<'a>) -> Option<String> {
        match name {
            JSXAttributeName::Identifier(id) => Some(id.name.to_string()),
            JSXAttributeName::NamespacedName(n) => {
                self.error("namespaced props are not supported", n.span);
                None
            }
        }
    }

    fn prop(&mut self, v: &str, name: &str, value: &str) -> String {
        let prop = self.use_helper("prop");
        format!("{prop}({v}, {}, {value});", quote(name))
    }

    /// The statement giving `node` (a generated name) to `ref={e}`: a
    /// signal is set to it and a function called with it (`impasto:rt`'s
    /// `ref`), else a variable or a field is assigned it. A binding that
    /// cannot be assigned (a `const`, an import) must hold a signal or a
    /// function, which `ref` checks with its name. Other expressions come
    /// back, to be a prop (a function or a signal there works as well).
    fn ref_target(
        &mut self,
        e: Expression<'a>,
        node: &str,
        g: &mut Gen<'a>,
    ) -> Result<String, Expression<'a>> {
        match without_wrappers(e) {
            Expression::Identifier(id) => {
                let ref_ = self.use_helper("ref");
                let name = id.name.to_string();
                Ok(if self.assignable(&name) {
                    format!("{ref_}({name}, {node}) || ({name} = {node});")
                } else {
                    format!("{ref_}({name}, {node}, {});", quote(&name))
                })
            }
            Expression::StaticMemberExpression(m) => {
                let m = m.unbox();
                let key = quote(&m.property.name);
                let object = g.hole(m.object);
                Ok(self.ref_field(&object, &key, node))
            }
            Expression::ComputedMemberExpression(m) => {
                let m = m.unbox();
                let object = g.hole(m.object);
                let key = g.hole(m.expression);
                Ok(self.ref_field(&object, &key, node))
            }
            e => Err(e),
        }
    }

    /// `ref={object[key]}`: each evaluated once.
    fn ref_field(&mut self, object: &str, key: &str, node: &str) -> String {
        let ref_ = self.use_helper("ref");
        format!(
            "(({HOLE}o, {HOLE}k) => {ref_}({HOLE}o[{HOLE}k], {node}) || ({HOLE}o[{HOLE}k] = {node}))({object}, {key});"
        )
    }

    fn host_attr(&mut self, v: &str, name: &str, e: Expression<'a>, g: &mut Gen<'a>) -> HostAttr {
        if name == "ref" {
            return HostAttr::Statement(match self.ref_target(e, v, g) {
                Ok(statement) => statement,
                Err(e) => {
                    let hole = g.hole(e);
                    self.prop(v, name, &hole)
                }
            });
        }
        let dynamic = if is_event(name) {
            !is_function(&e) && !matches!(e.without_parentheses(), Expression::Identifier(_))
        } else {
            is_dynamic(&e)
        };
        let hole = g.hole(e);
        if dynamic {
            HostAttr::Binding(format!("() => {hole}"))
        } else {
            HostAttr::Statement(self.prop(v, name, &hole))
        }
    }

    fn flush_host_bindings(&mut self, v: &str, bindings: &mut Vec<String>, body: &mut String) {
        if !bindings.is_empty() {
            let bind = self.use_helper("bindProp");
            body.push_str(&format!("{bind}({v}, {});", bindings.join(", ")));
            bindings.clear();
        }
    }

    /// A host element's children: static ones made and appended in order,
    /// runs of dynamic ones inserted before the next static one. Spacing
    /// between children (`<Text>a</Text> <Text>b</Text>`) is kept only where
    /// text shows: elsewhere it would be a node that shows nothing.
    fn host_children(
        &mut self,
        v: &str,
        children: oxc::allocator::Vec<'a, JSXChild<'a>>,
        shows_text: bool,
        g: &mut Gen<'a>,
        body: &mut String,
    ) {
        enum Item {
            Static(String),
            Dynamic(String),
        }
        let mut items = Vec::new();
        for child in children {
            match child {
                JSXChild::Text(t) => {
                    if let Some(text) = clean_text(&t.value)
                        && (shows_text || !is_spacing(&text))
                    {
                        let tv = self.var();
                        let make = self.use_helper("text");
                        body.push_str(&format!("const {tv} = {make}({});", quote(&text)));
                        items.push(Item::Static(tv));
                    }
                }
                JSXChild::Element(el) => {
                    let el = el.unbox();
                    match self.tag(&el.opening_element.name) {
                        Some(Tag::Host(core)) => {
                            let cv = self.host(el, core, g, body);
                            items.push(Item::Static(cv));
                        }
                        Some(Tag::Component(callee)) => {
                            items.push(Item::Dynamic(self.component(el, &callee, g)));
                        }
                        Some(Tag::If) => items.push(Item::Dynamic(self.if_(el, g))),
                        Some(Tag::Each) => items.push(Item::Dynamic(self.each(el, g))),
                        None => {}
                    }
                }
                JSXChild::Fragment(f) => {
                    items.push(Item::Dynamic(self.fragment(f.unbox(), g)));
                }
                JSXChild::ExpressionContainer(c) => {
                    if let Some(e) = self.expression(c.unbox().expression) {
                        items.push(Item::Dynamic(self.value(e, g, Mode::Value)));
                    }
                }
                JSXChild::Spread(s) => {
                    self.error("spread children are not supported", s.span);
                }
            }
        }
        let static_children: Vec<_> = items
            .iter()
            .filter_map(|item| match item {
                Item::Static(child) => Some(child.as_str()),
                Item::Dynamic(_) => None,
            })
            .collect();
        if !static_children.is_empty() {
            let append = self.use_helper("append");
            for children in static_children.chunks(64) {
                body.push_str(&format!("{append}({v}, {});", children.join(", ")));
            }
        }
        let mut run: Vec<&str> = Vec::new();
        for (i, item) in items.iter().enumerate() {
            match item {
                Item::Dynamic(value) => {
                    run.push(value);
                    let next_static = items[i + 1..].iter().find_map(|n| match n {
                        Item::Static(cv) => Some(cv.as_str()),
                        Item::Dynamic(_) => None,
                    });
                    let run_ends = !matches!(items.get(i + 1), Some(Item::Dynamic(_)));
                    if run_ends {
                        let value = match run.as_slice() {
                            [one] => (*one).to_owned(),
                            many => format!("[{}]", many.join(", ")),
                        };
                        let insert = self.use_helper("insert");
                        match next_static {
                            Some(marker) => {
                                body.push_str(&format!("{insert}({v}, {value}, {marker});"))
                            }
                            None => body.push_str(&format!("{insert}({v}, {value});")),
                        }
                        run.clear();
                    }
                }
                Item::Static(_) => {}
            }
        }
    }

    /// An expression as a child value: a function when it changes and the
    /// value is kept (`Mode::Value`).
    fn value(&mut self, e: Expression<'a>, g: &mut Gen<'a>, mode: Mode) -> String {
        let dynamic = mode == Mode::Value && is_dynamic(&e) && !is_function(&e);
        let hole = g.hole(e);
        if dynamic {
            format!("() => {hole}")
        } else {
            hole
        }
    }

    /// Children as values (text, elements, expressions), in order.
    fn children(
        &mut self,
        children: oxc::allocator::Vec<'a, JSXChild<'a>>,
        g: &mut Gen<'a>,
        mode: Mode,
    ) -> Vec<String> {
        let mut values = Vec::new();
        for child in children {
            match child {
                JSXChild::Text(t) => {
                    if let Some(text) = clean_text(&t.value) {
                        values.push(quote(&text));
                    }
                }
                JSXChild::Element(el) => values.push(self.element(el.unbox(), g)),
                JSXChild::Fragment(f) => values.push(self.fragment(f.unbox(), g)),
                JSXChild::ExpressionContainer(c) => {
                    if let Some(e) = self.expression(c.unbox().expression) {
                        values.push(self.value(e, g, mode));
                    }
                }
                JSXChild::Spread(s) => self.error("spread children are not supported", s.span),
            }
        }
        values
    }

    /// A component call with its props object.
    fn component(&mut self, el: JSXElement<'a>, callee: &str, g: &mut Gen<'a>) -> String {
        let mut parts: Vec<String> = Vec::new();
        let mut props: Vec<String> = Vec::new();
        let opening = el.opening_element.unbox();
        for attr in opening.attributes {
            match attr {
                JSXAttributeItem::Attribute(a) => {
                    let a = a.unbox();
                    let Some(name) = self.attr_name(&a.name) else {
                        continue;
                    };
                    let k = key(&name);
                    match a.value {
                        None => props.push(format!("{k}: true")),
                        Some(JSXAttributeValue::StringLiteral(s)) => {
                            props.push(format!("{k}: {}", quote(&s.value)));
                        }
                        Some(JSXAttributeValue::ExpressionContainer(c)) => {
                            if let Some(mut e) = self.expression(c.unbox().expression) {
                                // The ref takes what the component gives.
                                if name == "ref" {
                                    match self.ref_target(e, &format!("{HOLE}r"), g) {
                                        Ok(statement) => {
                                            props.push(format!("ref({HOLE}r) {{ {statement} }}"));
                                            continue;
                                        }
                                        Err(other) => e = other,
                                    }
                                }
                                let dynamic = is_dynamic(&e);
                                let hole = g.hole(e);
                                props.push(if dynamic {
                                    format!("get {k}() {{ return {hole}; }}")
                                } else {
                                    format!("{k}: {hole}")
                                });
                            }
                        }
                        Some(JSXAttributeValue::Element(child)) => {
                            let value = self.element(child.unbox(), g);
                            props.push(format!("get {k}() {{ return {value}; }}"));
                        }
                        Some(JSXAttributeValue::Fragment(f)) => {
                            let value = self.fragment(f.unbox(), g);
                            props.push(format!("get {k}() {{ return {value}; }}"));
                        }
                    }
                }
                JSXAttributeItem::SpreadAttribute(s) => {
                    let mut e = s.unbox().argument;
                    self.visit_expression(&mut e);
                    if !props.is_empty() {
                        parts.push(format!("{{ {} }}", props.join(", ")));
                        props.clear();
                    }
                    parts.push(g.hole(e));
                }
            }
        }
        // A lone child is read through the getter alone; among siblings an
        // expression that changes is a function of its own, which the insert
        // of the children runs alone (`impasto:rt`'s `insert`): reading it in
        // the getter would make the getter, and every sibling it makes,
        // run again.
        let mode = if child_count(&el.children) > 1 {
            Mode::Value
        } else {
            Mode::Getter
        };
        let values = self.children(el.children, g, mode);
        if !values.is_empty() {
            let value = match values.as_slice() {
                [one] => one.clone(),
                many => format!("[{}]", many.join(", ")),
            };
            props.push(format!("get children() {{ return {value}; }}"));
        }
        if !props.is_empty() || parts.is_empty() {
            parts.push(format!("{{ {} }}", props.join(", ")));
        }
        let props = if let [one] = parts.as_slice() {
            one.clone()
        } else {
            let merge = self.use_helper("merge");
            format!("{merge}({})", parts.join(", "))
        };
        let component = self.use_helper("component");
        format!("{component}({callee}, {props})")
    }

    /// The attributes of a control flow element, by name (each once).
    fn flow_attrs(
        &mut self,
        el_name: &str,
        attrs: oxc::allocator::Vec<'a, JSXAttributeItem<'a>>,
        allowed: &[&str],
        g: &mut Gen<'a>,
    ) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for attr in attrs {
            match attr {
                JSXAttributeItem::Attribute(a) => {
                    let a = a.unbox();
                    let Some(name) = self.attr_name(&a.name) else {
                        continue;
                    };
                    if !allowed.contains(&name.as_str()) {
                        self.error(
                            format!(
                                "<{el_name}> takes {}, not `{name}`",
                                allowed
                                    .iter()
                                    .map(|a| format!("`{a}`"))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ),
                            a.span,
                        );
                        continue;
                    }
                    let value = match a.value {
                        None => "true".to_owned(),
                        Some(JSXAttributeValue::StringLiteral(s)) => quote(&s.value),
                        Some(JSXAttributeValue::ExpressionContainer(c)) => {
                            let c = c.unbox();
                            // `<If>`'s `else` is a branch, kept as a child
                            // expression is: `else={label()}` follows `label`
                            // (an element is made once, as before).
                            let kept = name == "else"
                                && !matches!(
                                    c.expression,
                                    JSXExpression::JSXElement(_) | JSXExpression::JSXFragment(_)
                                );
                            match self.expression(c.expression) {
                                Some(e) if kept => self.value(e, g, Mode::Value),
                                Some(e) => g.hole(e),
                                None => continue,
                            }
                        }
                        Some(JSXAttributeValue::Element(child)) => self.element(child.unbox(), g),
                        Some(JSXAttributeValue::Fragment(f)) => self.fragment(f.unbox(), g),
                    };
                    out.push((name, value));
                }
                JSXAttributeItem::SpreadAttribute(s) => {
                    self.error(format!("<{el_name}> takes no spread props"), s.span);
                }
            }
        }
        out
    }

    /// `<If when={c} else={…}>…</If>`.
    fn if_(&mut self, el: JSXElement<'a>, g: &mut Gen<'a>) -> String {
        let span = el.span;
        let opening = el.opening_element.unbox();
        let attrs = self.flow_attrs("If", opening.attributes, &["when", "else"], g);
        let get = |name: &str| {
            attrs
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.clone())
        };
        let Some(when) = get("when") else {
            self.error("<If> needs `when`", span);
            return "undefined".to_owned();
        };
        let cond = self.use_helper("cond");
        // `{(user) => …}`: the child is called with an accessor of `when`'s
        // value, truthy while the branch shows (Solid's `<Show>`); `when`
        // is read through it, once per read. Once `when` turns falsy the
        // branch is disposed, but its `cleanup()`s and its children's prop
        // getters can still read the accessor: it keeps the branch's last
        // truthy value (the `NonNullable<T>` it is typed as). Each branch
        // made keeps its own, so a closed branch holds nothing.
        if lone_function_child(&el.children) {
            let mut render = String::new();
            for child in el.children {
                if let JSXChild::ExpressionContainer(c) = child
                    && let Some(e) = self.expression(c.unbox().expression)
                {
                    render = g.hole(e);
                }
            }
            let then = format!(
                "() => {{ let {HOLE}l; return ({render})(() => {{ const {HOLE}x = {HOLE}w(); \
                 return {HOLE}x ? ({HOLE}l = {HOLE}x) : {HOLE}l; }}); }}"
            );
            let branches = match get("else") {
                Some(otherwise) => format!("{then}, () => {otherwise}"),
                None => then,
            };
            return format!("(({HOLE}w) => {cond}({HOLE}w, {branches}))(() => {when})");
        }
        let values = self.children(el.children, g, Mode::Value);
        let then = match values.as_slice() {
            [] => "undefined".to_owned(),
            [one] => one.clone(),
            many => format!("[{}]", many.join(", ")),
        };
        match get("else") {
            Some(otherwise) => {
                format!("{cond}(() => {when}, () => {then}, () => {otherwise})")
            }
            None => format!("{cond}(() => {when}, () => {then})"),
        }
    }

    /// `<Each of={items} key={(item) => item.id}>{(item, index) => …}</Each>`.
    fn each(&mut self, el: JSXElement<'a>, g: &mut Gen<'a>) -> String {
        let span = el.span;
        let opening = el.opening_element.unbox();
        let attrs = self.flow_attrs("Each", opening.attributes, &["of", "key"], g);
        let get = |name: &str| {
            attrs
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.clone())
        };
        let Some(of) = get("of") else {
            self.error("<Each> needs `of`", span);
            return "undefined".to_owned();
        };
        let mut render = None;
        for child in el.children {
            match child {
                blank if is_blank_child(&blank) => {}
                JSXChild::ExpressionContainer(c) if render.is_none() => {
                    if let Some(e) = self.expression(c.unbox().expression) {
                        render = Some(g.hole(e));
                    }
                }
                other => {
                    self.error(
                        "<Each> takes one child: a function rendering an item, `{(item, index) => …}`",
                        other.span(),
                    );
                    return "undefined".to_owned();
                }
            }
        }
        let Some(render) = render else {
            self.error(
                "<Each> takes one child: a function rendering an item, `{(item, index) => …}`",
                span,
            );
            return "undefined".to_owned();
        };
        let each = self.use_helper("each");
        match get("key") {
            Some(key) => format!("{each}(() => {of}, {render}, {key})"),
            None => format!("{each}(() => {of}, {render})"),
        }
    }
}

/// Whether `children` are one function written in place, whitespace and
/// `{/* comments */}` aside (`<If>`'s `{(value) => …}`).
fn lone_function_child(children: &[JSXChild<'_>]) -> bool {
    let mut meaningful = children.iter().filter(|c| !is_blank_child(c));
    match (meaningful.next(), meaningful.next()) {
        (Some(JSXChild::ExpressionContainer(c)), None) => matches!(
            c.expression,
            JSXExpression::ArrowFunctionExpression(_) | JSXExpression::FunctionExpression(_)
        ),
        _ => false,
    }
}

/// Whitespace text or an empty `{/* comment */}`: children that render
/// nothing, as TypeScript ignores them.
fn is_blank_child(child: &JSXChild<'_>) -> bool {
    match child {
        JSXChild::Text(t) => clean_text(&t.value).is_none(),
        JSXChild::ExpressionContainer(c) => {
            matches!(c.expression, JSXExpression::EmptyExpression(_))
        }
        _ => false,
    }
}

fn member(m: &JSXMemberExpression<'_>) -> String {
    let object = match &m.object {
        JSXMemberExpressionObject::IdentifierReference(r) => r.name.to_string(),
        JSXMemberExpressionObject::MemberExpression(inner) => member(inner),
        JSXMemberExpressionObject::ThisExpression(_) => "this".to_owned(),
    };
    format!("{object}.{}", m.property.name)
}

/// Moves the holes into generated code and gives generated nodes `span`.
struct Splice<'a> {
    holes: Vec<Option<Expression<'a>>>,
    span: Span,
}

impl<'a> VisitMut<'a> for Splice<'a> {
    fn visit_expression(&mut self, e: &mut Expression<'a>) {
        if let Expression::Identifier(id) = e
            && let Some(i) = id
                .name
                .as_str()
                .strip_prefix(HOLE)
                .and_then(|n| n.parse::<usize>().ok())
            && let Some(hole) = self.holes.get_mut(i).and_then(Option::take)
        {
            *e = hole;
            return;
        }
        walk_mut::walk_expression(self, e);
    }

    fn visit_span(&mut self, span: &mut Span) {
        *span = self.span;
    }
}
