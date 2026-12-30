use std::collections::HashMap;
use std::path::{Path, PathBuf};

use oxc_span::Span;

use crate::exports::BarrelExport;
use crate::imports::{BarrelImport, BarrelImportStatement};
use crate::path::{get_import_path, in_node_modules, is_relative_specifier};
use crate::resolver::ModuleResolver;
use crate::{ReapedFile, SymbolKind};

pub fn rewrite(
    file_path: PathBuf,
    source: &str,
    statements: &[BarrelImportStatement],
    exports: &HashMap<String, BarrelExport>,
    resolver: &ModuleResolver,
) -> ReapedFile {
    let mut spans: Vec<Span> = Vec::with_capacity(statements.len());
    let mut content = String::with_capacity(source.len());
    let mut imports_rewritten = 0;
    let mut unresolved: Vec<String> = Vec::new();

    for stmt in statements {
        let mut rewritten = Vec::with_capacity(stmt.imports.len());
        for imp in &stmt.imports {
            let direct = exports.get(&imp.import_name).and_then(|export| {
                let specifier = import_specifier(export, &file_path, resolver)?;
                Some(format_import(imp, export, &specifier))
            });
            match direct {
                Some(line) => rewritten.push(line),
                None => unresolved.push(imp.import_name.clone()),
            }
        }

        // Leave the statement intact when nothing resolves: the consumer
        // stays as-broken-as-before, and dropping it would only mask the
        // mismatch. Names still flow into `unresolved` for the CLI.
        if rewritten.is_empty() {
            continue;
        }

        spans.push(expand_to_line_end(source, stmt.span));
        for line in rewritten {
            if imports_rewritten > 0 {
                content.push('\n');
            }
            content.push_str(&line);
            imports_rewritten += 1;
        }
    }
    spans.sort_by_key(|s| s.start);
    let body = remove_spans(source, &spans);

    if imports_rewritten > 0 {
        content.push('\n');
    }
    content.push_str(&body);

    ReapedFile {
        file_path,
        content,
        imports_rewritten,
        unresolved,
    }
}

/// The module specifier `from_file` should import `export` from, or `None`
/// when no correct one can be written.
fn import_specifier(
    export: &BarrelExport,
    from_file: &Path,
    resolver: &ModuleResolver,
) -> Option<String> {
    let specifier = &export.source_path;
    let Some(target) = &export.source_file_path else {
        // A relative literal is relative to the barrel, not to the consumer.
        return export.verbatim.then(|| specifier.clone());
    };
    // `~/utils` may map elsewhere under the consumer's own tsconfig. Packages
    // keep their name regardless: a path into `node_modules` is never right.
    let usable = if export.verbatim {
        in_node_modules(target) || resolver.resolve(specifier, from_file).as_ref() == Some(target)
    } else {
        !is_relative_specifier(specifier)
    };
    Some(if usable {
        specifier.clone()
    } else {
        get_import_path(from_file, target)
    })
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

/// Swallow the trailing newline so removing the statement doesn't leave a
/// blank line behind.
fn expand_to_line_end(source: &str, span: Span) -> Span {
    let end = span.end as usize;
    let new_end = source[end..]
        .find('\n')
        .map_or(source.len(), |i| end + i + 1);
    Span::new(span.start, new_end as u32)
}

/// Assumes `spans` is sorted ascending and non-overlapping.
fn remove_spans(source: &str, spans: &[Span]) -> String {
    let mut out = String::with_capacity(source.len());
    let mut cursor = 0;
    for span in spans {
        out.push_str(&source[cursor..span.start as usize]);
        cursor = span.end as usize;
    }
    out.push_str(&source[cursor..]);
    out
}
