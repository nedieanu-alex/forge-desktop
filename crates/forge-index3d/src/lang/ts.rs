use tree_sitter::Node;

use super::{
    Ex, MAX_DEPTH, collapse, end_line, field_txt, first_paragraph, mark_effects, strip_generics,
    txt,
};
use crate::graph::{
    E_CLIENT, E_PANIC, E_SERVER, F_DEFAULT, F_EXPORTED, F_METHOD, F_TEST, Kind, Lang, RawImport,
    RawNode, RefKind, fnv,
};

pub fn typescript() -> tree_sitter::Language {
    tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()
}

pub fn tsx() -> tree_sitter::Language {
    tree_sitter_typescript::LANGUAGE_TSX.into()
}

pub fn javascript() -> tree_sitter::Language {
    tree_sitter_javascript::LANGUAGE.into()
}

#[derive(Clone)]
struct Cx {
    owner: u32,
    mp: String,
    prefix: String,
    owner_ty: String,
    top: bool,
    exported: bool,
    default: bool,
    outer: Option<(u32, u32, u32)>,
    test: bool,
}

pub fn extract<'a>(ex: &mut Ex<'a>, root: Node<'a>, _lang: Lang) {
    let test = ex.nodes[0].q.contains(".test.") || ex.nodes[0].q.contains(".spec.");
    let cx = Cx {
        owner: 0,
        mp: String::new(),
        prefix: String::new(),
        owner_ty: String::new(),
        top: true,
        exported: false,
        default: false,
        outer: None,
        test,
    };
    directives(ex, root);
    visit(ex, root, &cx, 0);
}

fn directives(ex: &mut Ex<'_>, root: Node<'_>) {
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        match child.kind() {
            "comment" => continue,
            "expression_statement" => {
                let t = txt(child, ex.src).trim_matches(|c| c == '"' || c == '\'' || c == ';');
                if t == "use client" {
                    ex.effect(0, E_CLIENT);
                } else if t == "use server" {
                    ex.effect(0, E_SERVER);
                } else {
                    break;
                }
            }
            _ => break,
        }
    }
}

fn jsdoc(n: Node<'_>, src: &[u8]) -> (Vec<String>, u32, u32) {
    let mut start_byte = n.start_byte() as u32;
    let mut start_line = n.start_position().row as u32 + 1;
    let mut docs = Vec::new();
    let mut prev = n.prev_sibling();
    if let Some(p) = prev
        && p.kind() == "comment"
    {
        let t = txt(p, src);
        if t.starts_with("/**") {
            docs = t
                .trim_start_matches("/**")
                .trim_end_matches("*/")
                .lines()
                .map(|l| l.trim().trim_start_matches('*').trim().to_string())
                .collect();
            start_byte = p.start_byte() as u32;
            start_line = p.start_position().row as u32 + 1;
        }
        prev = None;
    }
    let _ = prev;
    (docs, start_byte, start_line)
}

fn signature(n: Node<'_>, src: &[u8]) -> String {
    let end = ["body", "value"]
        .iter()
        .filter_map(|f| n.child_by_field_name(f))
        .map(|b| b.start_byte())
        .min()
        .unwrap_or(n.end_byte());
    let text = src
        .get(n.start_byte()..end.max(n.start_byte()))
        .and_then(|b| std::str::from_utf8(b).ok())
        .unwrap_or("");
    collapse(
        text.trim_end()
            .trim_end_matches("=>")
            .trim_end()
            .trim_end_matches('{')
            .trim_end(),
        220,
    )
}

struct Spec<'b> {
    n: Node<'b>,
    kind: Kind,
    name: String,
    sig_node: Node<'b>,
    method: bool,
}

fn make_node<'a>(ex: &mut Ex<'a>, spec: &Spec<'a>, cx: &Cx) -> u32 {
    let (docs, jb, jl) = jsdoc(
        match cx.outer {
            Some(_) => spec.n.parent().unwrap_or(spec.n),
            None => spec.n,
        },
        ex.src,
    );
    let (sb, sl, eb, el) = match cx.outer {
        Some((sb, sl, eb)) => {
            let end_row = spec.n.parent().map_or_else(|| end_line(spec.n), end_line);
            (sb.min(jb), sl.min(jl), eb, end_row)
        }
        None => (jb, jl, spec.n.end_byte() as u32, end_line(spec.n)),
    };
    let sb = super::line_start(ex.src, sb);
    let mut flags = 0;
    if cx.exported {
        flags |= F_EXPORTED;
    }
    if cx.default {
        flags |= F_DEFAULT;
    }
    if spec.method {
        flags |= F_METHOD;
    }
    if cx.test {
        flags |= F_TEST;
    }
    let raw = RawNode {
        k: spec.kind,
        n: spec.name.clone(),
        q: format!("{}{}", cx.prefix, spec.name),
        sig: signature(spec.sig_node, ex.src),
        doc: first_paragraph(&docs, 240),
        sl,
        el,
        sb,
        eb,
        p: Some(cx.owner),
        h: fnv(ex.src.get(sb as usize..eb as usize).unwrap_or(&[])),
        f: flags,
        e: 0,
        mp: cx.mp.clone(),
        ow: cx.owner_ty.clone(),
        ids: String::new(),
        lit: String::new(),
    };
    ex.push_node(raw)
}

fn is_function(kind: &str) -> bool {
    matches!(
        kind,
        "arrow_function" | "function_expression" | "function" | "generator_function"
    )
}

fn visit<'a>(ex: &mut Ex<'a>, n: Node<'a>, cx: &Cx, depth: u32) {
    if depth > MAX_DEPTH {
        return;
    }
    match n.kind() {
        "string" | "template_string" | "jsx_text" => ex.literal(cx.owner, txt(n, ex.src)),
        "comment" | "regex" | "string_fragment" => {}
        "export_statement" => export(ex, n, cx, depth),
        "import_statement" => import(ex, n, cx),
        "function_declaration" | "generator_function_declaration" | "function_signature" => {
            let name = {
                let t = field_txt(n, "name", ex.src);
                if t.is_empty() { "default" } else { t }
            };
            declare(
                ex,
                Spec {
                    n,
                    kind: Kind::Fn,
                    name: name.to_string(),
                    sig_node: n,
                    method: false,
                },
                cx,
                depth,
            );
        }
        "class_declaration" | "abstract_class_declaration" | "class" => {
            let t = field_txt(n, "name", ex.src);
            let name = if t.is_empty() { "default" } else { t };
            class(ex, n, name, cx, depth);
        }
        "interface_declaration" | "type_alias_declaration" | "enum_declaration" => {
            let name = field_txt(n, "name", ex.src);
            if name.is_empty() {
                return;
            }
            declare(
                ex,
                Spec {
                    n,
                    kind: Kind::Type,
                    name: name.to_string(),
                    sig_node: n,
                    method: false,
                },
                cx,
                depth,
            );
        }
        "internal_module" | "module" => {
            let name = field_txt(n, "name", ex.src);
            if name.is_empty() {
                return;
            }
            let idx = make_node(
                ex,
                &Spec {
                    n,
                    kind: Kind::Module,
                    name: name.to_string(),
                    sig_node: n,
                    method: false,
                },
                cx,
            );
            let mut inner = cx.clone();
            inner.owner = idx;
            inner.prefix = format!("{}{}.", cx.prefix, name);
            inner.mp = if cx.mp.is_empty() {
                name.to_string()
            } else {
                format!("{}.{}", cx.mp, name)
            };
            inner.outer = None;
            inner.exported = false;
            inner.default = false;
            if let Some(body) = n.child_by_field_name("body") {
                visit_children(ex, body, &inner, depth + 1);
            }
        }
        "lexical_declaration" | "variable_declaration" => variables(ex, n, cx, depth),
        "ambient_declaration" => visit_children(ex, n, cx, depth + 1),
        "method_definition" | "method_signature" | "abstract_method_signature" => {
            let name = field_txt(n, "name", ex.src);
            if name.is_empty() {
                return;
            }
            declare(
                ex,
                Spec {
                    n,
                    kind: Kind::Fn,
                    name: name.trim_matches(|c| c == '"' || c == '\'').to_string(),
                    sig_node: n,
                    method: true,
                },
                cx,
                depth,
            );
        }
        "public_field_definition" | "field_definition" => {
            let name_node = n
                .child_by_field_name("name")
                .or_else(|| n.child_by_field_name("property"));
            let name = name_node.map_or("", |c| txt(c, ex.src));
            let value = n.child_by_field_name("value");
            if let Some(v) = value
                && is_function(v.kind())
                && !name.is_empty()
            {
                declare(
                    ex,
                    Spec {
                        n,
                        kind: Kind::Fn,
                        name: name.to_string(),
                        sig_node: n,
                        method: true,
                    },
                    cx,
                    depth,
                );
            } else {
                visit_children(ex, n, cx, depth + 1);
            }
        }
        "call_expression" => {
            call(ex, n, cx);
            visit_children(ex, n, cx, depth + 1);
        }
        "new_expression" => {
            if let Some(c) = n.child_by_field_name("constructor") {
                let (name, qual) = member_parts(c, ex.src);
                ex.add_ref(cx.owner, name, qual, RefKind::Call);
            }
            visit_children(ex, n, cx, depth + 1);
        }
        "jsx_opening_element" | "jsx_self_closing_element" => {
            if let Some(name) = n.child_by_field_name("name") {
                let (base, qual) = member_parts(name, ex.src);
                if base.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                    ex.add_ref(cx.owner, base, qual, RefKind::Jsx);
                }
                ex.ident(cx.owner, base);
            }
            visit_children(ex, n, cx, depth + 1);
        }
        "type_identifier" => {
            let t = txt(n, ex.src);
            ex.ident(cx.owner, t);
            ex.add_ref(cx.owner, t, "", RefKind::Type);
        }
        "nested_type_identifier" => {
            let name = field_txt(n, "name", ex.src);
            let qual = field_txt(n, "module", ex.src);
            ex.ident(cx.owner, name);
            ex.add_ref(cx.owner, name, qual, RefKind::Type);
        }
        "identifier" => {
            let t = txt(n, ex.src);
            ex.ident(cx.owner, t);
            let upper = t.chars().next().is_some_and(|c| c.is_ascii_uppercase());
            let value_position = n
                .parent()
                .is_some_and(|p| matches!(p.kind(), "arguments" | "pair" | "array"));
            if upper || value_position {
                ex.add_ref(cx.owner, t, "", RefKind::Ident);
            }
        }
        "property_identifier" | "shorthand_property_identifier" | "private_property_identifier" => {
            ex.ident(cx.owner, txt(n, ex.src));
        }
        kind => {
            mark_effects(ex, cx.owner, kind);
            if kind == "member_expression"
                && matches!(field_txt(n, "property", ex.src), "unwrap" | "assert")
            {
                ex.effect(cx.owner, E_PANIC);
            }
            visit_children(ex, n, cx, depth + 1);
        }
    }
}

fn visit_children<'a>(ex: &mut Ex<'a>, n: Node<'a>, cx: &Cx, depth: u32) {
    let mut cursor = n.walk();
    for child in n.children(&mut cursor) {
        visit(ex, child, cx, depth);
    }
}

fn member_parts<'a>(n: Node<'a>, src: &'a [u8]) -> (&'a str, &'a str) {
    match n.kind() {
        "member_expression" => (
            field_txt(n, "property", src),
            n.child_by_field_name("object").map_or("", |o| txt(o, src)),
        ),
        "nested_identifier" | "jsx_namespace_name" => {
            let t = txt(n, src);
            match t.rsplit_once(['.', ':']) {
                Some((q, b)) => (b, q),
                None => (t, ""),
            }
        }
        _ => (txt(n, src), ""),
    }
}

fn call<'a>(ex: &mut Ex<'a>, n: Node<'a>, cx: &Cx) {
    let Some(f) = n.child_by_field_name("function") else {
        return;
    };
    match f.kind() {
        "identifier" => {
            let name = txt(f, ex.src);
            if name == "require" {
                return;
            }
            ex.add_ref(cx.owner, name, "", RefKind::Call);
        }
        "member_expression" => {
            let (name, obj) = member_parts(f, ex.src);
            let simple = obj == "this" || obj.chars().all(|c| c.is_alphanumeric() || c == '_');
            let obj = if simple { obj } else { "" };
            ex.add_ref(cx.owner, name, obj, RefKind::Method);
        }
        _ => {}
    }
}

fn declare<'a>(ex: &mut Ex<'a>, spec: Spec<'a>, cx: &Cx, depth: u32) {
    let idx = make_node(ex, &spec, cx);
    let mut inner = cx.clone();
    inner.owner = idx;
    inner.top = false;
    inner.outer = None;
    inner.exported = false;
    inner.default = false;
    let n = spec.n;
    let name_node = n.child_by_field_name("name");
    let mut cursor = n.walk();
    for child in n.children(&mut cursor) {
        if name_node.is_some_and(|nn| nn.id() == child.id()) {
            continue;
        }
        visit(ex, child, &inner, depth + 1);
    }
}

fn class<'a>(ex: &mut Ex<'a>, n: Node<'a>, name: &'a str, cx: &Cx, depth: u32) {
    let idx = make_node(
        ex,
        &Spec {
            n,
            kind: Kind::Type,
            name: name.to_string(),
            sig_node: n,
            method: false,
        },
        cx,
    );
    let mut inner = cx.clone();
    inner.owner = idx;
    inner.prefix = format!("{}{}.", cx.prefix, name);
    inner.owner_ty = name.to_string();
    inner.outer = None;
    inner.exported = false;
    inner.default = false;
    let body = n.child_by_field_name("body");
    let mut cursor = n.walk();
    for child in n.children(&mut cursor) {
        if body.is_some_and(|b| b.id() == child.id()) {
            continue;
        }
        if child.kind() == "class_heritage" {
            heritage(ex, child, idx);
        }
        if child.kind() != "identifier" && child.kind() != "type_identifier" {
            visit(ex, child, &inner, depth + 1);
        }
    }
    if let Some(body) = body {
        let mut member_cx = inner.clone();
        member_cx.top = true;
        let mut cursor = body.walk();
        for child in body.children(&mut cursor) {
            visit(ex, child, &member_cx, depth + 1);
        }
    }
}

fn heritage<'a>(ex: &mut Ex<'a>, n: Node<'a>, idx: u32) {
    let mut cursor = n.walk();
    for clause in n.children(&mut cursor) {
        let mut c2 = clause.walk();
        for t in clause.named_children(&mut c2) {
            let (base, qual) = match t.kind() {
                "identifier" | "type_identifier" => (txt(t, ex.src), ""),
                "generic_type" => t
                    .child_by_field_name("name")
                    .map_or(("", ""), |i| member_parts(i, ex.src)),
                "member_expression" | "nested_type_identifier" => member_parts(t, ex.src),
                _ => ("", ""),
            };
            ex.add_ref(idx, base, qual, RefKind::Impl);
        }
    }
}

fn variables<'a>(ex: &mut Ex<'a>, n: Node<'a>, cx: &Cx, depth: u32) {
    let mut cursor = n.walk();
    for decl in n.named_children(&mut cursor) {
        if decl.kind() != "variable_declarator" {
            continue;
        }
        let name_node = decl.child_by_field_name("name");
        let value = decl.child_by_field_name("value");
        let name = name_node
            .filter(|c| c.kind() == "identifier")
            .map_or("", |c| txt(c, ex.src));
        let wrapped = value.is_some_and(|v| {
            v.kind() == "call_expression"
                && has_function_arg(v, depth)
                && (cx.exported || starts_upper(name))
        });
        let func = value.is_some_and(|v| is_function(v.kind())) || wrapped;
        if cx.top && !name.is_empty() {
            let kind = if func { Kind::Fn } else { Kind::Item };
            let mut spec_cx = cx.clone();
            if cx.outer.is_none() {
                spec_cx.outer = Some((
                    n.start_byte() as u32,
                    n.start_position().row as u32 + 1,
                    n.end_byte() as u32,
                ));
            }
            let spec = Spec {
                n: decl,
                kind,
                name: name.to_string(),
                sig_node: decl,
                method: false,
            };
            let idx = make_variable(ex, &spec, &spec_cx, n, value);
            let mut inner = cx.clone();
            inner.owner = idx;
            inner.top = false;
            inner.outer = None;
            inner.exported = false;
            if let Some(v) = value {
                visit(ex, v, &inner, depth + 1);
            }
        } else {
            let mut inner = cx.clone();
            inner.exported = false;
            if let Some(v) = value {
                visit(ex, v, &inner, depth + 1);
            }
            if let Some(nn) = name_node
                && nn.kind() != "identifier"
            {
                visit(ex, nn, &inner, depth + 1);
            }
        }
    }
}

fn make_variable<'a>(
    ex: &mut Ex<'a>,
    spec: &Spec<'a>,
    cx: &Cx,
    decl_stmt: Node<'a>,
    value: Option<Node<'a>>,
) -> u32 {
    let (docs, jb, jl) = jsdoc(
        decl_stmt
            .parent()
            .filter(|p| p.kind() == "export_statement")
            .unwrap_or(decl_stmt),
        ex.src,
    );
    let stmt = decl_stmt
        .parent()
        .filter(|p| p.kind() == "export_statement")
        .unwrap_or(decl_stmt);
    let sb = jb.min(stmt.start_byte() as u32);
    let sl = jl.min(stmt.start_position().row as u32 + 1);
    let sb = super::line_start(ex.src, sb);
    let eb = stmt.end_byte() as u32;
    let el = end_line(stmt);
    let mut flags = 0;
    if cx.exported {
        flags |= F_EXPORTED;
    }
    if cx.default {
        flags |= F_DEFAULT;
    }
    if cx.test {
        flags |= F_TEST;
    }
    let raw = RawNode {
        k: spec.kind,
        n: spec.name.clone(),
        q: format!("{}{}", cx.prefix, spec.name),
        sig: variable_signature(stmt, value, ex.src),
        doc: first_paragraph(&docs, 240),
        sl,
        el,
        sb,
        eb,
        p: Some(cx.owner),
        h: fnv(ex.src.get(sb as usize..eb as usize).unwrap_or(&[])),
        f: flags,
        e: 0,
        mp: cx.mp.clone(),
        ow: cx.owner_ty.clone(),
        ids: String::new(),
        lit: String::new(),
    };
    ex.push_node(raw)
}

fn variable_signature(stmt: Node<'_>, value: Option<Node<'_>>, src: &[u8]) -> String {
    let end = value
        .map(|v| {
            v.child_by_field_name("body")
                .map_or(v.end_byte(), |b| b.start_byte())
        })
        .unwrap_or(stmt.end_byte())
        .max(stmt.start_byte());
    let text = src
        .get(stmt.start_byte()..end)
        .and_then(|b| std::str::from_utf8(b).ok())
        .unwrap_or("");
    collapse(
        text.trim_end()
            .trim_end_matches("=>")
            .trim_end()
            .trim_end_matches('{')
            .trim_end(),
        220,
    )
}

fn starts_upper(s: &str) -> bool {
    s.chars().next().is_some_and(|c| c.is_ascii_uppercase())
}

fn has_function_arg(call: Node<'_>, depth: u32) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    let Some(args) = call.child_by_field_name("arguments") else {
        return false;
    };
    let mut cursor = args.walk();
    args.named_children(&mut cursor).any(|a| {
        is_function(a.kind()) || (a.kind() == "call_expression" && has_function_arg(a, depth + 1))
    })
}

fn export<'a>(ex: &mut Ex<'a>, n: Node<'a>, cx: &Cx, depth: u32) {
    let source = n
        .child_by_field_name("source")
        .map(|s| unquote(txt(s, ex.src)));
    let mut is_default = false;
    let mut cursor = n.walk();
    for child in n.children(&mut cursor) {
        if child.kind() == "default" {
            is_default = true;
        }
    }
    if let Some(decl) = n.child_by_field_name("declaration") {
        let mut inner = cx.clone();
        inner.exported = true;
        inner.default = is_default;
        inner.outer = Some((
            n.start_byte() as u32,
            n.start_position().row as u32 + 1,
            n.end_byte() as u32,
        ));
        visit(ex, decl, &inner, depth + 1);
        return;
    }
    if let Some(value) = n.child_by_field_name("value") {
        match value.kind() {
            "identifier" => {
                ex.imports.push(RawImport {
                    s: cx.mp.clone(),
                    l: "default".into(),
                    p: String::new(),
                    n: txt(value, ex.src).to_string(),
                    g: false,
                    x: true,
                });
            }
            kind if is_function(kind) => {
                let mut inner = cx.clone();
                inner.exported = true;
                inner.default = true;
                inner.outer = Some((
                    n.start_byte() as u32,
                    n.start_position().row as u32 + 1,
                    n.end_byte() as u32,
                ));
                let spec = Spec {
                    n: value,
                    kind: Kind::Fn,
                    name: "default".into(),
                    sig_node: value,
                    method: false,
                };
                declare(ex, spec, &inner, depth + 1);
            }
            _ => visit(ex, value, cx, depth + 1),
        }
        return;
    }
    let mut cursor = n.walk();
    let mut star = false;
    for child in n.children(&mut cursor) {
        match child.kind() {
            "*" => star = true,
            "export_clause" => {
                let mut c2 = child.walk();
                for spec in child.named_children(&mut c2) {
                    if spec.kind() != "export_specifier" {
                        continue;
                    }
                    let name = field_txt(spec, "name", ex.src);
                    let alias = field_txt(spec, "alias", ex.src);
                    let exported = if alias.is_empty() { name } else { alias };
                    ex.imports.push(RawImport {
                        s: cx.mp.clone(),
                        l: exported.to_string(),
                        p: source.clone().unwrap_or_default(),
                        n: name.to_string(),
                        g: false,
                        x: true,
                    });
                }
            }
            _ => {}
        }
    }
    if star && let Some(src) = source {
        ex.imports.push(RawImport {
            s: cx.mp.clone(),
            l: String::new(),
            p: src,
            n: String::new(),
            g: true,
            x: true,
        });
    }
}

fn unquote(s: &str) -> String {
    s.trim_matches(|c| c == '"' || c == '\'' || c == '`')
        .to_string()
}

fn import<'a>(ex: &mut Ex<'a>, n: Node<'a>, cx: &Cx) {
    let Some(source) = n.child_by_field_name("source") else {
        return;
    };
    let spec = unquote(txt(source, ex.src));
    let mut cursor = n.walk();
    for child in n.children(&mut cursor) {
        if child.kind() != "import_clause" {
            continue;
        }
        let mut c2 = child.walk();
        for part in child.named_children(&mut c2) {
            match part.kind() {
                "identifier" => ex.imports.push(RawImport {
                    s: cx.mp.clone(),
                    l: txt(part, ex.src).to_string(),
                    p: spec.clone(),
                    n: "default".into(),
                    g: false,
                    x: false,
                }),
                "namespace_import" => {
                    let mut c3 = part.walk();
                    let local = part
                        .named_children(&mut c3)
                        .find(|c| c.kind() == "identifier")
                        .map_or("", |c| txt(c, ex.src));
                    ex.imports.push(RawImport {
                        s: cx.mp.clone(),
                        l: local.to_string(),
                        p: spec.clone(),
                        n: "*".into(),
                        g: false,
                        x: false,
                    });
                }
                "named_imports" => {
                    let mut c3 = part.walk();
                    for s in part.named_children(&mut c3) {
                        if s.kind() != "import_specifier" {
                            continue;
                        }
                        let name = field_txt(s, "name", ex.src);
                        let alias = field_txt(s, "alias", ex.src);
                        let local = if alias.is_empty() { name } else { alias };
                        ex.imports.push(RawImport {
                            s: cx.mp.clone(),
                            l: local.to_string(),
                            p: spec.clone(),
                            n: name.to_string(),
                            g: false,
                            x: false,
                        });
                    }
                }
                _ => {}
            }
        }
    }
}

pub fn route_tokens(path: &str) -> Vec<String> {
    let parts: Vec<&str> = path.split('/').collect();
    let Some(file) = parts.last() else {
        return Vec::new();
    };
    let stem = file.rsplit_once('.').map_or(*file, |(s, _)| s);
    let special = matches!(
        stem,
        "page" | "layout" | "route" | "loading" | "error" | "template"
    );
    let Some(pos) = parts.iter().position(|p| *p == "app" || *p == "pages") else {
        return Vec::new();
    };
    if parts[pos] == "app" && !special {
        return Vec::new();
    }
    let mut out = Vec::new();
    for seg in &parts[pos + 1..parts.len() - 1] {
        if seg.starts_with('(') {
            continue;
        }
        let seg = seg.trim_matches(|c| c == '[' || c == ']' || c == '.');
        if !seg.is_empty() {
            out.push(seg.to_string());
        }
    }
    if parts[pos] == "pages" && !matches!(stem, "index" | "_app" | "_document") {
        out.push(strip_generics(stem));
    }
    if special {
        out.push(stem.to_string());
    }
    out
}
