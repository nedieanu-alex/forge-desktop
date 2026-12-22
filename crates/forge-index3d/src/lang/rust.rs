use tree_sitter::Node;

use super::{
    Ex, MAX_DEPTH, collapse, end_line, field_txt, first_paragraph, mark_effects, strip_generics,
    txt,
};
use crate::graph::{F_EXPORTED, F_METHOD, F_TEST, Kind, RawImport, RawNode, RefKind, fnv};

pub fn language() -> tree_sitter::Language {
    tree_sitter_rust::LANGUAGE.into()
}

#[derive(Clone)]
struct Cx {
    owner: u32,
    mp: String,
    prefix: String,
    owner_ty: String,
    test: bool,
}

pub fn extract<'a>(ex: &mut Ex<'a>, root: Node<'a>) {
    let cx = Cx {
        owner: 0,
        mp: String::new(),
        prefix: String::new(),
        owner_ty: String::new(),
        test: false,
    };
    let doc = inner_doc(root, ex.src);
    ex.nodes[0].doc = doc;
    visit(ex, root, &cx, 0);
}

fn inner_doc(root: Node<'_>, src: &[u8]) -> String {
    let mut lines = Vec::new();
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        if child.kind() != "line_comment" {
            break;
        }
        let t = txt(child, src);
        match t.strip_prefix("//!") {
            Some(rest) => lines.push(rest.to_string()),
            None => break,
        }
    }
    first_paragraph(&lines, 240)
}

fn visit<'a>(ex: &mut Ex<'a>, n: Node<'a>, cx: &Cx, depth: u32) {
    if depth > MAX_DEPTH {
        return;
    }
    match n.kind() {
        "function_item" | "function_signature_item" => item(ex, n, cx, depth, Kind::Fn),
        "struct_item" | "enum_item" | "union_item" | "trait_item" | "type_item" => {
            item(ex, n, cx, depth, Kind::Type)
        }
        "const_item" | "static_item" | "macro_definition" => item(ex, n, cx, depth, Kind::Item),
        "enum_variant" => {
            let name = n.child_by_field_name("name");
            if let Some(nn) = name {
                ex.ident(cx.owner, txt(nn, ex.src));
            }
            let mut cursor = n.walk();
            for child in n.children(&mut cursor) {
                if name.is_some_and(|nn| nn.id() == child.id()) {
                    continue;
                }
                visit(ex, child, cx, depth + 1);
            }
        }
        "impl_item" => impl_item(ex, n, cx, depth),
        "mod_item" => mod_item(ex, n, cx, depth),
        "use_declaration" => use_decl(ex, n, cx),
        "string_literal" | "raw_string_literal" => ex.literal(cx.owner, txt(n, ex.src)),
        "attribute_item" => {
            let inside_body = n.parent().is_some_and(|p| {
                matches!(p.kind(), "enum_variant_list" | "field_declaration_list")
            });
            if inside_body {
                let mut found = Vec::new();
                attr_strings(n, ex.src, &mut found);
                for t in found {
                    ex.literal(cx.owner, &t);
                }
            }
        }
        "line_comment" | "block_comment" | "inner_attribute_item" | "char_literal" => {}
        "call_expression" => {
            call(ex, n, cx);
            let func = n.child_by_field_name("function");
            let mut cursor = n.walk();
            for child in n.children(&mut cursor) {
                if func.is_some_and(|f| f.id() == child.id()) {
                    descend_callee(ex, child, cx, depth + 1);
                } else {
                    visit(ex, child, cx, depth + 1);
                }
            }
        }
        "macro_invocation" => {
            let name = n.child_by_field_name("macro");
            if let Some(m) = name {
                let (base, qual) = split_path(m, ex.src);
                ex.add_ref(cx.owner, base, qual, RefKind::Macro);
                macro_effect(ex, cx, base);
            }
            let mut cursor = n.walk();
            for child in n.children(&mut cursor) {
                if name.is_some_and(|m| m.id() == child.id()) {
                    continue;
                }
                visit(ex, child, cx, depth + 1);
            }
        }
        "identifier" => {
            let t = txt(n, ex.src);
            ex.ident(cx.owner, t);
            let upper = t.chars().next().is_some_and(|c| c.is_ascii_uppercase());
            let value_position = n.parent().is_some_and(|p| {
                matches!(
                    p.kind(),
                    "arguments" | "field_initializer" | "shorthand_field_initializer"
                )
            });
            if upper || value_position {
                ex.add_ref(cx.owner, t, "", RefKind::Ident);
            }
        }
        "type_identifier" => {
            let t = txt(n, ex.src);
            ex.ident(cx.owner, t);
            ex.add_ref(cx.owner, t, "", RefKind::Type);
        }
        "scoped_identifier" | "scoped_type_identifier" => {
            let (base, qual) = split_path(n, ex.src);
            ex.ident(cx.owner, base);
            let kind = if n.kind() == "scoped_type_identifier" {
                RefKind::Type
            } else {
                RefKind::Ident
            };
            ex.add_ref(cx.owner, base, qual, kind);
        }
        "field_identifier" => {
            let t = txt(n, ex.src);
            ex.ident(cx.owner, t);
            if matches!(t, "unwrap" | "expect") && !cx.test {
                ex.effect(cx.owner, crate::graph::E_PANIC);
            }
            if t == "lock" {
                ex.effect(cx.owner, crate::graph::E_LOCK);
            }
        }
        kind => {
            mark_effects(ex, cx.owner, kind);
            let mut cursor = n.walk();
            for child in n.children(&mut cursor) {
                visit(ex, child, cx, depth + 1);
            }
        }
    }
}

fn macro_effect(ex: &mut Ex<'_>, cx: &Cx, name: &str) {
    if matches!(name, "panic" | "unreachable" | "todo" | "unimplemented") && !cx.test {
        ex.effect(cx.owner, crate::graph::E_PANIC);
    }
}

fn descend_callee<'a>(ex: &mut Ex<'a>, f: Node<'a>, cx: &Cx, depth: u32) {
    match f.kind() {
        "identifier" => ex.ident(cx.owner, txt(f, ex.src)),
        "scoped_identifier" => {
            let (base, _) = split_path(f, ex.src);
            ex.ident(cx.owner, base);
        }
        "field_expression" => {
            if let Some(v) = f.child_by_field_name("value") {
                visit(ex, v, cx, depth + 1);
            }
            let name = field_txt(f, "field", ex.src);
            ex.ident(cx.owner, name);
            if matches!(name, "unwrap" | "expect") && !cx.test {
                ex.effect(cx.owner, crate::graph::E_PANIC);
            }
            if name == "lock" {
                ex.effect(cx.owner, crate::graph::E_LOCK);
            }
        }
        "generic_function" => {
            if let Some(inner) = f.child_by_field_name("function") {
                descend_callee(ex, inner, cx, depth + 1);
            }
            if let Some(args) = f.child_by_field_name("type_arguments") {
                visit(ex, args, cx, depth + 1);
            }
        }
        _ => visit(ex, f, cx, depth + 1),
    }
}

fn call<'a>(ex: &mut Ex<'a>, n: Node<'a>, cx: &Cx) {
    let Some(mut f) = n.child_by_field_name("function") else {
        return;
    };
    while f.kind() == "generic_function" {
        match f.child_by_field_name("function") {
            Some(inner) => f = inner,
            None => return,
        }
    }
    match f.kind() {
        "identifier" => ex.add_ref(cx.owner, txt(f, ex.src), "", RefKind::Call),
        "scoped_identifier" => {
            let (base, qual) = split_path(f, ex.src);
            ex.add_ref(cx.owner, base, qual, RefKind::Call);
        }
        "field_expression" => {
            let name = field_txt(f, "field", ex.src);
            let recv = f
                .child_by_field_name("value")
                .map_or("", |v| txt(v, ex.src));
            let recv = if recv == "self" { "self" } else { "" };
            ex.add_ref(cx.owner, name, recv, RefKind::Method);
        }
        _ => {}
    }
}

fn split_path<'a>(n: Node<'a>, src: &'a [u8]) -> (&'a str, &'a str) {
    match n.kind() {
        "scoped_identifier" | "scoped_type_identifier" => {
            let name = field_txt(n, "name", src);
            let qual = field_txt(n, "path", src);
            (name, qual)
        }
        _ => (txt(n, src), ""),
    }
}

fn path_segments(n: Node<'_>, src: &[u8], out: &mut Vec<String>, depth: u32) {
    if depth > MAX_DEPTH {
        return;
    }
    match n.kind() {
        "scoped_identifier" => {
            if let Some(p) = n.child_by_field_name("path") {
                path_segments(p, src, out, depth + 1);
            }
            out.push(field_txt(n, "name", src).to_string());
        }
        "generic_type" => {
            if let Some(t) = n.child_by_field_name("type") {
                path_segments(t, src, out, depth + 1);
            }
        }
        _ => out.push(strip_generics(txt(n, src))),
    }
}

fn use_decl<'a>(ex: &mut Ex<'a>, n: Node<'a>, cx: &Cx) {
    let public = {
        let mut cursor = n.walk();
        n.children(&mut cursor)
            .any(|c| c.kind() == "visibility_modifier")
    };
    let Some(arg) = n.child_by_field_name("argument") else {
        return;
    };
    let mut out = Vec::new();
    use_tree(arg, Vec::new(), ex.src, &mut out, 0);
    for (local, path, glob) in out {
        ex.imports.push(RawImport {
            s: cx.mp.clone(),
            l: local,
            p: path.join("::"),
            n: String::new(),
            g: glob,
            x: public,
        });
    }
}

fn use_tree(
    n: Node<'_>,
    prefix: Vec<String>,
    src: &[u8],
    out: &mut Vec<(String, Vec<String>, bool)>,
    depth: u32,
) {
    if depth > MAX_DEPTH {
        return;
    }
    match n.kind() {
        "identifier" | "crate" | "self" | "super" | "scoped_identifier" => {
            let mut path = prefix.clone();
            path_segments(n, src, &mut path, depth);
            if n.kind() == "self" {
                path = prefix;
            }
            if let Some(last) = path.last().cloned() {
                out.push((last, path, false));
            }
        }
        "use_as_clause" => {
            let mut path = prefix;
            if let Some(p) = n.child_by_field_name("path") {
                path_segments(p, src, &mut path, depth);
            }
            let alias = field_txt(n, "alias", src).to_string();
            if alias != "_" && !alias.is_empty() {
                out.push((alias, path, false));
            }
        }
        "scoped_use_list" => {
            let mut path = prefix;
            if let Some(p) = n.child_by_field_name("path") {
                path_segments(p, src, &mut path, depth);
            }
            if let Some(list) = n.child_by_field_name("list") {
                use_tree(list, path, src, out, depth + 1);
            }
        }
        "use_list" => {
            let mut cursor = n.walk();
            for child in n.named_children(&mut cursor) {
                use_tree(child, prefix.clone(), src, out, depth + 1);
            }
        }
        "use_wildcard" => {
            let mut path = prefix;
            let mut cursor = n.walk();
            for child in n.named_children(&mut cursor) {
                path_segments(child, src, &mut path, depth);
            }
            out.push((String::new(), path, true));
        }
        _ => {}
    }
}

const QUIET_ATTRS: [&str; 10] = [
    "cfg", "cfg_attr", "allow", "warn", "deny", "derive", "path", "serde", "feature", "expect",
];

fn attr_strings(n: Node<'_>, src: &[u8], out: &mut Vec<String>) {
    let text = txt(n, src);
    let name: String = text
        .trim_start_matches('#')
        .trim_start_matches('[')
        .trim_start()
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    if QUIET_ATTRS.contains(&name.as_str()) {
        return;
    }
    collect_strings(n, src, out, 0);
}

fn collect_strings(n: Node<'_>, src: &[u8], out: &mut Vec<String>, depth: u32) {
    if depth > MAX_DEPTH {
        return;
    }
    if matches!(n.kind(), "string_literal" | "raw_string_literal") {
        out.push(txt(n, src).to_string());
        return;
    }
    let mut cursor = n.walk();
    for child in n.children(&mut cursor) {
        collect_strings(child, src, out, depth + 1);
    }
}

struct Lead {
    sb: u32,
    sl: u32,
    doc: Vec<String>,
    test: bool,
    lits: Vec<String>,
}

fn lead(n: Node<'_>, src: &[u8]) -> Lead {
    let mut out = Lead {
        sb: n.start_byte() as u32,
        sl: n.start_position().row as u32 + 1,
        doc: Vec::new(),
        test: false,
        lits: Vec::new(),
    };
    let mut docs_rev = Vec::new();
    let mut cur = n.prev_sibling();
    while let Some(p) = cur {
        let t = txt(p, src);
        match p.kind() {
            "attribute_item" => {
                let flat: String = t.chars().filter(|c| !c.is_whitespace()).collect();
                if flat == "#[test]" || flat.ends_with("::test]") || flat.contains("cfg(test)") {
                    out.test = true;
                }
                attr_strings(p, src, &mut out.lits);
            }
            "line_comment" if t.starts_with("///") => {
                docs_rev.push(t.trim_start_matches('/').trim().to_string());
            }
            "block_comment" if t.starts_with("/**") => {
                docs_rev.push(
                    t.trim_start_matches("/**")
                        .trim_end_matches("*/")
                        .trim()
                        .to_string(),
                );
            }
            _ => break,
        }
        out.sb = p.start_byte() as u32;
        out.sl = p.start_position().row as u32 + 1;
        cur = p.prev_sibling();
    }
    docs_rev.reverse();
    out.doc = docs_rev;
    out.sb = super::line_start(src, out.sb);
    out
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
    collapse(text.trim_end().trim_end_matches('{').trim_end(), 220)
}

fn item<'a>(ex: &mut Ex<'a>, n: Node<'a>, cx: &Cx, depth: u32, kind: Kind) {
    let name_node = n.child_by_field_name("name");
    let name = name_node.map_or("", |c| txt(c, ex.src));
    if name.is_empty() {
        return;
    }
    let lead = lead(n, ex.src);
    let mut flags = 0;
    let public = {
        let mut cursor = n.walk();
        n.children(&mut cursor)
            .any(|c| c.kind() == "visibility_modifier")
    };
    if public {
        flags |= F_EXPORTED;
    }
    if lead.test || cx.test {
        flags |= F_TEST;
    }
    let in_body = n.parent().is_some_and(|p| p.kind() == "declaration_list");
    if !cx.owner_ty.is_empty() && kind == Kind::Fn && in_body {
        flags |= F_METHOD;
    }
    let qname = format!("{}{}", cx.prefix, name);
    let sb = lead.sb;
    let eb = n.end_byte() as u32;
    let raw = RawNode {
        k: kind,
        n: name.to_string(),
        q: qname,
        sig: signature(n, ex.src),
        doc: first_paragraph(&lead.doc, 240),
        sl: lead.sl,
        el: end_line(n),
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
    let idx = ex.push_node(raw);
    for t in &lead.lits {
        ex.literal(idx, t);
    }
    let mut inner = cx.clone();
    inner.owner = idx;
    inner.test = cx.test || lead.test;
    if kind == Kind::Type && n.kind() == "trait_item" {
        inner.prefix = format!("{}{}::", cx.prefix, name);
        inner.owner_ty = name.to_string();
    } else if kind == Kind::Fn {
        inner.prefix = format!("{}{}::", cx.prefix, name);
    }
    let mut cursor = n.walk();
    for child in n.children(&mut cursor) {
        if name_node.is_some_and(|nn| nn.id() == child.id()) {
            continue;
        }
        visit(ex, child, &inner, depth + 1);
    }
}

fn base_type_name<'a>(n: Node<'a>, src: &'a [u8], depth: u32) -> &'a str {
    if depth > MAX_DEPTH {
        return "";
    }
    match n.kind() {
        "type_identifier" => txt(n, src),
        "generic_type" => n
            .child_by_field_name("type")
            .map_or("", |t| base_type_name(t, src, depth + 1)),
        "scoped_type_identifier" => field_txt(n, "name", src),
        "reference_type" | "pointer_type" => n
            .child_by_field_name("type")
            .map_or("", |t| base_type_name(t, src, depth + 1)),
        _ => {
            let mut cursor = n.walk();
            for child in n.named_children(&mut cursor) {
                let found = base_type_name(child, src, depth + 1);
                if !found.is_empty() {
                    return found;
                }
            }
            ""
        }
    }
}

fn impl_item<'a>(ex: &mut Ex<'a>, n: Node<'a>, cx: &Cx, depth: u32) {
    let ty_node = n.child_by_field_name("type");
    let trait_node = n.child_by_field_name("trait");
    let ty = ty_node.map_or("", |t| base_type_name(t, ex.src, 0));
    let lead = lead(n, ex.src);
    let header = signature(n, ex.src);
    let sb = lead.sb;
    let eb = n.end_byte() as u32;
    let mut flags = 0;
    if lead.test || cx.test {
        flags |= F_TEST;
    }
    let raw = RawNode {
        k: Kind::Type,
        n: ty.to_string(),
        q: header.clone(),
        sig: header,
        doc: first_paragraph(&lead.doc, 240),
        sl: lead.sl,
        el: end_line(n),
        sb,
        eb,
        p: Some(cx.owner),
        h: fnv(ex.src.get(sb as usize..eb as usize).unwrap_or(&[])),
        f: flags,
        e: 0,
        mp: cx.mp.clone(),
        ow: "impl".to_string(),
        ids: String::new(),
        lit: String::new(),
    };
    let idx = ex.push_node(raw);
    if let Some(t) = trait_node {
        let (base, qual) = match t.kind() {
            "generic_type" => t
                .child_by_field_name("type")
                .map_or(("", ""), |inner| split_path(inner, ex.src)),
            _ => split_path(t, ex.src),
        };
        ex.add_ref(idx, base, qual, RefKind::Impl);
    }
    if let Some(t) = ty_node {
        let (base, qual) = match t.kind() {
            "generic_type" => t
                .child_by_field_name("type")
                .map_or(("", ""), |inner| split_path(inner, ex.src)),
            _ => split_path(t, ex.src),
        };
        ex.add_ref(idx, base, qual, RefKind::Type);
    }
    let inner = Cx {
        owner: idx,
        mp: cx.mp.clone(),
        prefix: format!("{}{}::", cx.prefix, ty),
        owner_ty: ty.to_string(),
        test: cx.test || lead.test,
    };
    if let Some(body) = n.child_by_field_name("body") {
        let mut cursor = body.walk();
        for child in body.children(&mut cursor) {
            visit(ex, child, &inner, depth + 1);
        }
    }
}

fn mod_item<'a>(ex: &mut Ex<'a>, n: Node<'a>, cx: &Cx, depth: u32) {
    let name = field_txt(n, "name", ex.src);
    let Some(body) = n.child_by_field_name("body") else {
        return;
    };
    if name.is_empty() {
        return;
    }
    let lead = lead(n, ex.src);
    let sb = lead.sb;
    let eb = n.end_byte() as u32;
    let mut flags = 0;
    if lead.test || cx.test {
        flags |= F_TEST;
    }
    let public = {
        let mut cursor = n.walk();
        n.children(&mut cursor)
            .any(|c| c.kind() == "visibility_modifier")
    };
    if public {
        flags |= F_EXPORTED;
    }
    let mp = if cx.mp.is_empty() {
        name.to_string()
    } else {
        format!("{}::{}", cx.mp, name)
    };
    let raw = RawNode {
        k: Kind::Module,
        n: name.to_string(),
        q: format!("{}{}", cx.prefix, name),
        sig: signature(n, ex.src),
        doc: first_paragraph(&lead.doc, 240),
        sl: lead.sl,
        el: end_line(n),
        sb,
        eb,
        p: Some(cx.owner),
        h: fnv(ex.src.get(sb as usize..eb as usize).unwrap_or(&[])),
        f: flags,
        e: 0,
        mp: cx.mp.clone(),
        ow: String::new(),
        ids: String::new(),
        lit: String::new(),
    };
    let idx = ex.push_node(raw);
    let inner = Cx {
        owner: idx,
        mp,
        prefix: format!("{}{}::", cx.prefix, name),
        owner_ty: String::new(),
        test: cx.test || lead.test,
    };
    let mut cursor = body.walk();
    for child in body.children(&mut cursor) {
        visit(ex, child, &inner, depth + 1);
    }
}
