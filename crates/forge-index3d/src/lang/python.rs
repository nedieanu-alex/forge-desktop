use tree_sitter::Node;

use super::{Decl, Ex, MAX_DEPTH, collapse, end_line, field_txt, first_paragraph, line_start, txt};
use crate::graph::{
    E_AWAIT, E_DB, E_ENV, E_FS, E_LOCK, E_NET, E_PANIC, E_PROCESS, E_TRY, F_EXPORTED, F_METHOD,
    F_TEST, Kind, RawImport, RefKind,
};

pub fn language() -> tree_sitter::Language {
    tree_sitter_python::LANGUAGE.into()
}

#[derive(Clone)]
struct Cx {
    owner: u32,
    prefix: String,
    class: String,
    in_class_body: bool,
    module_level: bool,
}

pub fn extract<'a>(ex: &mut Ex<'a>, root: Node<'a>) {
    let cx = Cx {
        owner: 0,
        prefix: String::new(),
        class: String::new(),
        in_class_body: false,
        module_level: true,
    };
    ex.nodes[0].doc = docstring(root, ex.src);
    visit(ex, root, &cx, 0);
}

fn docstring(body: Node<'_>, src: &[u8]) -> String {
    let mut cursor = body.walk();
    let first = body
        .named_children(&mut cursor)
        .find(|c| c.kind() != "comment");
    let Some(stmt) = first.filter(|c| c.kind() == "expression_statement") else {
        return String::new();
    };
    let Some(string) = stmt.named_child(0).filter(|c| c.kind() == "string") else {
        return String::new();
    };
    let text = txt(string, src)
        .trim_start_matches(|c: char| c.is_ascii_alphabetic())
        .trim_matches(|c| c == '"' || c == '\'');
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    first_paragraph(&lines, 240)
}

fn visit<'a>(ex: &mut Ex<'a>, n: Node<'a>, cx: &Cx, depth: u32) {
    if depth > MAX_DEPTH {
        return;
    }
    match n.kind() {
        "comment" => {}
        "string" => {
            ex.literal(cx.owner, txt(n, ex.src));
            let mut cursor = n.walk();
            for child in n.named_children(&mut cursor) {
                if child.kind() == "interpolation" {
                    visit_children(ex, child, cx, depth + 1);
                }
            }
        }
        "decorated_definition" => {
            if let Some(def) = n.child_by_field_name("definition") {
                define(ex, def, n, cx, depth);
            }
        }
        "function_definition" | "class_definition" => define(ex, n, n, cx, depth),
        "import_statement" => import(ex, n),
        "import_from_statement" => import_from(ex, n),
        "future_import_statement" => {}
        "assignment" => assignment(ex, n, cx, depth),
        "call" => {
            call(ex, n, cx);
            visit_children(ex, n, cx, depth + 1);
        }
        "attribute" => {
            let t = txt(n, ex.src);
            let flag = dotted_effect(&unaliased(ex, t));
            if flag != 0 {
                ex.effect(cx.owner, flag);
            }
            visit_children(ex, n, cx, depth + 1);
        }
        "type" => {
            type_refs(ex, n, cx, depth);
        }
        "identifier" => {
            let t = txt(n, ex.src);
            ex.ident(cx.owner, t);
            let upper = t.chars().next().is_some_and(|c| c.is_ascii_uppercase());
            let value = n
                .parent()
                .is_some_and(|p| matches!(p.kind(), "argument_list" | "pair" | "list" | "tuple"));
            if upper || value {
                ex.add_ref(cx.owner, t, "", RefKind::Ident);
            }
        }
        kind => {
            if matches!(kind, "for_statement" | "while_statement" | "with_statement") {
                let mut inner = cx.clone();
                inner.module_level = false;
                visit_children(ex, n, &inner, depth + 1);
                return;
            }
            match kind {
                "raise_statement" | "try_statement" => ex.effect(cx.owner, E_TRY),
                "await" => ex.effect(cx.owner, E_AWAIT),
                "assert_statement" => ex.effect(cx.owner, E_PANIC),
                _ => {}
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

fn type_refs<'a>(ex: &mut Ex<'a>, n: Node<'a>, cx: &Cx, depth: u32) {
    if depth > MAX_DEPTH {
        return;
    }
    if n.kind() == "identifier" {
        let t = txt(n, ex.src);
        ex.ident(cx.owner, t);
        ex.add_ref(cx.owner, t, "", RefKind::Type);
        return;
    }
    let mut cursor = n.walk();
    for child in n.named_children(&mut cursor) {
        type_refs(ex, child, cx, depth + 1);
    }
}

fn define<'a>(ex: &mut Ex<'a>, def: Node<'a>, outer: Node<'a>, cx: &Cx, depth: u32) {
    let name = field_txt(def, "name", ex.src);
    if name.is_empty() {
        visit_children(ex, def, cx, depth + 1);
        return;
    }
    let is_class = def.kind() == "class_definition";
    let method = !is_class && cx.in_class_body;
    let body = def.child_by_field_name("body");
    let head_end = body.map_or(def.end_byte(), |b| b.start_byte());
    let head = ex
        .src
        .get(def.start_byte()..head_end)
        .and_then(|b| std::str::from_utf8(b).ok())
        .unwrap_or("");
    let mut sig = String::new();
    if outer.id() != def.id() {
        let mut cursor = outer.walk();
        for child in outer.children(&mut cursor) {
            if child.kind() == "decorator" {
                sig.push_str(txt(child, ex.src));
                sig.push(' ');
            }
        }
    }
    sig.push_str(head.trim_end().trim_end_matches(':'));
    let mut flags = 0;
    if !name.starts_with('_') || (name.starts_with("__") && name.ends_with("__")) {
        flags |= F_EXPORTED;
    }
    if method {
        flags |= F_METHOD;
    }
    if !is_class && name.starts_with("test_") {
        flags |= F_TEST;
    }
    let idx = ex.declare(Decl {
        kind: if is_class { Kind::Type } else { Kind::Fn },
        name: name.to_string(),
        qname: format!("{}{}", cx.prefix, name),
        sig: collapse(&sig, 220),
        doc: body.map_or_else(String::new, |b| docstring(b, ex.src)),
        lines: (outer.start_position().row as u32 + 1, end_line(def)),
        bytes: (
            line_start(ex.src, outer.start_byte() as u32) as usize,
            def.end_byte(),
        ),
        parent: cx.owner,
        flags,
        module: String::new(),
        owner_type: cx.class.clone(),
    });
    let inner = Cx {
        owner: idx,
        prefix: format!("{}{}.", cx.prefix, name),
        class: if is_class {
            name.to_string()
        } else {
            cx.class.clone()
        },
        in_class_body: is_class,
        module_level: false,
    };
    if outer.id() != def.id() {
        let mut cursor = outer.walk();
        for child in outer.children(&mut cursor) {
            if child.kind() == "decorator" {
                visit_children(ex, child, &inner, depth + 1);
            }
        }
    }
    let name_node = def.child_by_field_name("name");
    let superclasses = def.child_by_field_name("superclasses");
    if let Some(list) = superclasses {
        let mut cursor = list.walk();
        for base in list.named_children(&mut cursor) {
            let base = match base.kind() {
                "subscript" => base.child_by_field_name("value").unwrap_or(base),
                _ => base,
            };
            match base.kind() {
                "identifier" => ex.add_ref(idx, txt(base, ex.src), "", RefKind::Impl),
                "attribute" => ex.add_ref(
                    idx,
                    field_txt(base, "attribute", ex.src),
                    field_txt(base, "object", ex.src),
                    RefKind::Impl,
                ),
                _ => {}
            }
        }
    }
    let mut cursor = def.walk();
    for child in def.children(&mut cursor) {
        if name_node.is_some_and(|x| x.id() == child.id()) {
            continue;
        }
        visit(ex, child, &inner, depth + 1);
    }
}

fn assignment<'a>(ex: &mut Ex<'a>, n: Node<'a>, cx: &Cx, depth: u32) {
    let name = n
        .child_by_field_name("left")
        .filter(|l| l.kind() == "identifier")
        .map_or("", |l| txt(l, ex.src));
    let statement = n.parent().filter(|p| p.kind() == "expression_statement");
    let (true, false, Some(stmt)) = (cx.module_level, name.is_empty(), statement) else {
        visit_children(ex, n, cx, depth + 1);
        return;
    };
    let head = ex
        .src
        .get(stmt.start_byte()..stmt.end_byte().min(stmt.start_byte() + 400))
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default();
    let idx = ex.declare(Decl {
        kind: Kind::Item,
        name: name.to_string(),
        qname: name.to_string(),
        sig: collapse(&head, 160),
        doc: String::new(),
        lines: (stmt.start_position().row as u32 + 1, end_line(stmt)),
        bytes: (
            line_start(ex.src, stmt.start_byte() as u32) as usize,
            stmt.end_byte(),
        ),
        parent: cx.owner,
        flags: if name.starts_with('_') { 0 } else { F_EXPORTED },
        module: String::new(),
        owner_type: String::new(),
    });
    let mut inner = cx.clone();
    inner.owner = idx;
    inner.module_level = false;
    visit_children(ex, n, &inner, depth + 1);
}

fn call<'a>(ex: &mut Ex<'a>, n: Node<'a>, cx: &Cx) {
    let Some(f) = n.child_by_field_name("function") else {
        return;
    };
    match f.kind() {
        "identifier" => {
            let name = txt(f, ex.src);
            if name == "open" {
                ex.effect(cx.owner, E_FS);
            }
            ex.add_ref(cx.owner, name, "", RefKind::Call);
        }
        "attribute" => {
            let name = field_txt(f, "attribute", ex.src);
            let object = field_txt(f, "object", ex.src);
            let qual = if object == "cls" {
                "self"
            } else if object == "super()" || object.starts_with("super(") {
                "super"
            } else if object
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
            {
                object
            } else {
                ""
            };
            if matches!(
                name,
                "read_text" | "write_text" | "read_bytes" | "write_bytes"
            ) {
                ex.effect(cx.owner, E_FS);
            }
            ex.add_ref(cx.owner, name, qual, RefKind::Method);
        }
        _ => {}
    }
}

fn unaliased(ex: &Ex<'_>, text: &str) -> String {
    let Some((head, rest)) = text.split_once('.') else {
        return text.to_string();
    };
    match ex.imports.iter().find(|i| i.n == "*" && i.l == head) {
        Some(import) => format!("{}.{rest}", import.p),
        None => text.to_string(),
    }
}

fn dotted_effect(text: &str) -> u16 {
    let Some((head, rest)) = text.split_once('.') else {
        return 0;
    };
    let member = rest.split(['.', '(']).next().unwrap_or("");
    match head {
        "subprocess" => E_PROCESS,
        "shutil" => E_FS,
        "requests" | "httpx" | "urllib" | "socket" | "aiohttp" => E_NET,
        "sqlite3" | "psycopg" | "psycopg2" | "sqlalchemy" => E_DB,
        "threading" | "asyncio" if member.ends_with("Lock") => E_LOCK,
        "os" => match member {
            "environ" | "getenv" | "putenv" => E_ENV,
            "system" | "popen" | "execv" | "execve" | "spawnl" | "spawnv" | "fork" => E_PROCESS,
            "remove" | "unlink" | "makedirs" | "mkdir" | "rename" | "rmdir" | "listdir"
            | "scandir" | "walk" | "replace" => E_FS,
            _ => 0,
        },
        _ => 0,
    }
}

fn dotted<'a>(n: Node<'a>, src: &'a [u8]) -> (&'a str, &'a str) {
    if n.kind() == "aliased_import" {
        (field_txt(n, "name", src), field_txt(n, "alias", src))
    } else {
        (txt(n, src), "")
    }
}

fn push_import(ex: &mut Ex<'_>, local: &str, path: &str, name: &str, glob: bool) {
    ex.imports.push(RawImport {
        s: String::new(),
        l: local.to_string(),
        p: path.to_string(),
        n: name.to_string(),
        g: glob,
        x: false,
    });
}

fn import<'a>(ex: &mut Ex<'a>, n: Node<'a>) {
    let mut cursor = n.walk();
    for child in n.children_by_field_name("name", &mut cursor) {
        let (path, alias) = dotted(child, ex.src);
        let local = if alias.is_empty() { path } else { alias };
        push_import(ex, local, path, "*", false);
        ex.ident(0, local);
    }
}

fn import_from<'a>(ex: &mut Ex<'a>, n: Node<'a>) {
    let module = field_txt(n, "module_name", ex.src).replace([' ', '\n'], "");
    if module.is_empty() {
        return;
    }
    let mut cursor = n.walk();
    let glob = n
        .children(&mut cursor)
        .any(|c| c.kind() == "wildcard_import");
    if glob {
        push_import(ex, "", &module, "", true);
        return;
    }
    let mut cursor = n.walk();
    for child in n.children_by_field_name("name", &mut cursor) {
        let (name, alias) = dotted(child, ex.src);
        let local = if alias.is_empty() { name } else { alias };
        push_import(ex, local, &module, name, false);
        ex.ident(0, local);
    }
}
