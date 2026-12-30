use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::exports::BarrelExport;
use crate::imports::{BarrelImport, BarrelImportStatement};
use crate::path::{explicit_suffix, get_import_path, in_node_modules, is_relative_specifier};
use crate::resolver::ModuleResolver;
use crate::{ReapedFile, SymbolKind};

/// Replaces each barrel import where it stands. Everything around it is kept,
/// so shebangs, `'use client'`, header comments and code sharing its line survive.
pub fn rewrite(
    file_path: PathBuf,
    source: &str,
    statements: &[BarrelImportStatement],
    exports: &HashMap<String, BarrelExport>,
    resolver: &ModuleResolver,
) -> ReapedFile {
    let newline = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut content = String::with_capacity(source.len());
    let mut cursor = 0;
    let mut imports_rewritten = 0;
    let mut unresolved: Vec<String> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();

    for stmt in statements {
        skipped.extend(stmt.reexport.clone());

        let mut lines = Vec::with_capacity(stmt.imports.len());
        let mut kept = Vec::new();
        for imp in &stmt.imports {
            if imp.kind == SymbolKind::Namespace {
                skipped.push(format!("import {}", imp.span.source_text(source)));
                kept.push(imp);
                continue;
            }
            match direct_import(imp, stmt, exports, &file_path, resolver) {
                Some(line) => lines.push(line),
                None => {
                    unresolved.push(imp.import_name.clone());
                    kept.push(imp);
                }
            }
        }

        // Leave the statement intact when nothing resolves: the consumer
        // stays as-broken-as-before, and dropping it would only mask the
        // mismatch. Names still flow into `unresolved` for the CLI.
        if lines.is_empty() {
            continue;
        }
        imports_rewritten += lines.len();
        if !kept.is_empty() {
            lines.push(narrowed_import(source, stmt, &kept));
        }

        content.push_str(&source[cursor..stmt.span.start as usize]);
        content.push_str(&lines.join(newline));
        cursor = stmt.span.end as usize;
    }
    content.push_str(&source[cursor..]);

    ReapedFile {
        file_path,
        content,
        imports_rewritten,
        unresolved,
        skipped,
        syntax_error: false,
        write_error: None,
    }
}

/// `stmt` reduced to the specifiers in `kept`. Reuses the source text, so
/// quotes, renames and import attributes stay as written.
fn narrowed_import(source: &str, stmt: &BarrelImportStatement, kept: &[&BarrelImport]) -> String {
    let texts = |named: bool| {
        kept.iter()
            .filter(move |imp| (imp.kind == SymbolKind::Named) == named)
            .map(|imp| imp.span.source_text(source))
            .collect::<Vec<_>>()
    };
    let mut clauses: Vec<String> = texts(false).into_iter().map(String::from).collect();
    let named = texts(true);
    if !named.is_empty() {
        clauses.push(format!("{{ {} }}", named.join(", ")));
    }
    let type_prefix = if stmt.type_only { "type " } else { "" };
    let tail = &source[stmt.specifier_span.start as usize..stmt.span.end as usize];
    format!("import {type_prefix}{} from {tail}", clauses.join(", "))
}

/// The import that bypasses the barrel, or `None` when there isn't a valid one.
fn direct_import(
    imp: &BarrelImport,
    stmt: &BarrelImportStatement,
    exports: &HashMap<String, BarrelExport>,
    from_file: &Path,
    resolver: &ModuleResolver,
) -> Option<String> {
    let export = exports.get(&imp.import_name)?;
    // A module inside the barrel may import its own export through the barrel.
    if export.source_file_path.as_deref() == Some(from_file) {
        return None;
    }
    let specifier = import_specifier(export, stmt, from_file, resolver)?;
    Some(format_import(imp, export, &specifier))
}

/// The module specifier `from_file` should import `export` from, or `None`
/// when no correct one can be written.
fn import_specifier(
    export: &BarrelExport,
    stmt: &BarrelImportStatement,
    from_file: &Path,
    resolver: &ModuleResolver,
) -> Option<String> {
    let specifier = &export.source_path;
    let Some(target) = &export.source_file_path else {
        // A relative literal is relative to the barrel, not to the consumer.
        return export.verbatim.then(|| specifier.clone());
    };
    let extension = stmt.explicit_extension.as_deref();
    let suffix = extension.map_or("", |ext| explicit_suffix(target, ext));
    let relative = || format!("{}{suffix}", get_import_path(from_file, target));
    let reaches_target =
        |specifier: &str| resolver.resolve(specifier, from_file).as_ref() == Some(target);

    if export.verbatim {
        // `~/utils` may map elsewhere under the consumer's own tsconfig.
        // Packages keep their name regardless: a path into `node_modules` is
        // never right.
        let usable = in_node_modules(target) || reaches_target(specifier);
        return Some(if usable {
            specifier.clone()
        } else {
            relative()
        });
    }
    if is_relative_specifier(specifier) {
        return Some(relative());
    }
    // The alias can reach the barrel but not the files behind it, for example
    // when a package's `exports` only lists its entry point. A consumer that
    // already uses a relative path isn't bound by that.
    let aliased = format!("{specifier}{suffix}");
    if reaches_target(&aliased) {
        Some(aliased)
    } else {
        stmt.relative.then(relative)
    }
}

fn format_import(imp: &BarrelImport, export: &BarrelExport, specifier: &str) -> String {
    let type_prefix = if imp.type_import { "type " } else { "" };
    let local = imp.local_name.as_deref().unwrap_or(&imp.import_name);
    let imported = &export.imported_name;

    let binding = match export.kind {
        SymbolKind::Default => local.to_string(),
        SymbolKind::Namespace => format!("* as {local}"),
        SymbolKind::Named if imported == local => format!("{{ {local} }}"),
        SymbolKind::Named => format!("{{ {imported} as {local} }}"),
    };
    format!("import {type_prefix}{binding} from '{specifier}';")
}
