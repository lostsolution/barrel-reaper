use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use globset::{Glob, GlobMatcher};
use ignore::{DirEntry, WalkBuilder};
use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_parser::Parser;
use oxc_span::{GetSpan, Span};
use rayon::prelude::*;

use crate::path::{is_relative_specifier, source_type};
use crate::resolver::ModuleResolver;
use crate::{Context, ReapError, SymbolKind};

/// Skipped even when not in `.gitignore` (common build outputs that
/// projects routinely forget to ignore).
const DEFAULT_IGNORED_DIRS: &[&str] = &[
    "node_modules",
    "target",
    "dist",
    "build",
    ".cache",
    ".next",
    ".turbo",
    ".svelte-kit",
    "coverage",
    "out",
];

#[derive(Debug, Clone)]
pub struct BarrelImport {
    pub import_name: String,
    pub local_name: Option<String>,
    /// How the consumer wrote it. `Namespace` can't be split per name.
    pub kind: SymbolKind,
    pub type_import: bool,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct BarrelImportStatement {
    pub span: Span,
    /// The quoted module specifier.
    pub specifier_span: Span,
    /// The statement is `import type ...`.
    pub type_only: bool,
    /// The consumer reached the barrel by a relative path, not by its alias.
    pub relative: bool,
    /// `js` when the consumer wrote `../lib/index.js`.
    pub explicit_extension: Option<String>,
    pub imports: Vec<BarrelImport>,
    /// Set for `export ... from` statements, which are reported and left as is.
    pub reexport: Option<String>,
}

#[derive(Debug, Clone)]
pub struct BarrelImportInfo {
    pub file_path: PathBuf,
    pub statements: Vec<BarrelImportStatement>,
}

pub fn find_barrel_imports(
    ctx: &Context,
    resolver: &ModuleResolver,
) -> Result<Vec<BarrelImportInfo>, ReapError> {
    walk_barrel_candidates(ctx, resolver, |path, _source, statements| {
        Some(BarrelImportInfo {
            file_path: path.to_path_buf(),
            statements: statements?,
        })
    })
}

/// Discovery pipeline: walk, fast-string pre-filter, parse, extract barrel
/// import statements, then hand `(path, source, statements)` to `process`.
/// Each file is read exactly once; files with no barrel imports are dropped
/// before `process` runs. `statements` is `None` for a file that imports the
/// barrel but doesn't parse. Results are sorted by path.
pub(crate) fn walk_barrel_candidates<T, F>(
    ctx: &Context,
    resolver: &ModuleResolver,
    process: F,
) -> Result<Vec<T>, ReapError>
where
    F: Fn(&Path, &str, Option<Vec<BarrelImportStatement>>) -> Option<T> + Send + Sync,
    T: Send,
{
    let barrel_path = dunce::canonicalize(&ctx.barrel_file)
        .map_err(|err| ReapError::BarrelFile(ctx.barrel_file.clone(), err))?;
    // oxc_resolver's per-file tsconfig walk-up needs absolute paths.
    // Canonicalizing the root once avoids a syscall per candidate. `dunce`
    // drops Windows' `\\?\` prefix, as oxc_resolver does, so paths compare equal.
    let root = dunce::canonicalize(&ctx.root_dir)
        .map_err(|err| ReapError::RootDir(ctx.root_dir.clone(), err))?;
    let needles = build_needles(ctx, &barrel_path);
    let barrel_dir = barrel_path.parent().unwrap_or(&root);
    let matcher: Option<GlobMatcher> = ctx
        .search_glob
        .as_deref()
        .map(|g| Glob::new(g).map(|g| g.compile_matcher()))
        .transpose()
        .map_err(ReapError::SearchGlob)?;

    let walked = AtomicUsize::new(0);
    let needle_passed = AtomicUsize::new(0);
    let had_barrel = AtomicUsize::new(0);
    let misses: Mutex<Vec<String>> = Mutex::default();
    let bump = |c: &AtomicUsize| {
        if ctx.debug {
            c.fetch_add(1, Ordering::Relaxed);
        }
    };

    let mut results: Vec<(PathBuf, T)> = WalkBuilder::new(&root)
        .standard_filters(true)
        .filter_entry(|entry| {
            entry
                .file_name()
                .to_str()
                .is_none_or(|name| !DEFAULT_IGNORED_DIRS.contains(&name))
        })
        .build()
        .filter_map(Result::ok)
        .filter(|entry| is_candidate_file(entry, &root, matcher.as_ref()))
        .filter(|entry| entry.path() != barrel_path)
        .par_bridge()
        .filter_map(|entry| {
            bump(&walked);
            let path = entry.path();
            let source = fs::read_to_string(path).ok()?;
            if !path.starts_with(barrel_dir) && !could_have_barrel_import(&source, &needles) {
                return None;
            }
            bump(&needle_passed);
            let statements =
                extract_barrel_statements(path, &source, &barrel_path, resolver, &needles);
            if statements.as_ref().is_some_and(Vec::is_empty) {
                if ctx.debug {
                    let rel = path.strip_prefix(&root).unwrap_or(path);
                    let outcomes = specifier_outcomes(path, &source, resolver);
                    let miss = format!("debug skipped: {}\n{outcomes}", rel.display());
                    misses.lock().unwrap().push(miss);
                }
                return None;
            }
            bump(&had_barrel);
            let result = process(path, &source, statements)?;
            Some((path.to_path_buf(), result))
        })
        .collect();
    results.sort_by(|(a, _), (b, _)| a.cmp(b));

    if ctx.debug {
        let mut misses = misses.into_inner().unwrap();
        misses.sort();
        eprint!("{}", misses.concat());
        eprintln!(
            "debug: walked {} · {} passed needle · {} had barrel imports",
            walked.load(Ordering::Relaxed),
            needle_passed.load(Ordering::Relaxed),
            had_barrel.load(Ordering::Relaxed),
        );
    }
    Ok(results.into_iter().map(|(_, result)| result).collect())
}

/// Short strings any file outside the barrel's directory must contain to
/// import it. The alias catches `@lib`-style imports; the directory name
/// catches relative ones like `../lib`. The directory is taken both as given
/// and canonicalized, since a symlink can go by either name. The enclosing
/// package's directory covers `../packages/lib` where `main` is the barrel, and
/// the file name covers a barrel that isn't an `index`.
///
/// Files below the barrel's directory can import it as `.` or `../index`,
/// so they skip this filter.
fn build_needles(ctx: &Context, barrel_path: &Path) -> Vec<String> {
    let dir_name = |file: &Path| Some(file.parent()?.file_name()?.to_str()?.to_string());
    let package_dir = barrel_path
        .ancestors()
        .find(|dir| dir.join("package.json").exists())
        .and_then(|dir| Some(dir.file_name()?.to_str()?.to_string()));
    let stem = barrel_path
        .file_stem()
        .and_then(|stem| Some(stem.to_str()?.to_string()));
    [
        ctx.alias().map(String::from),
        dir_name(&ctx.barrel_file),
        dir_name(barrel_path),
        package_dir,
        stem.filter(|stem| stem != "index"),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn could_have_barrel_import(source: &str, needles: &[String]) -> bool {
    needles.is_empty() || needles.iter().any(|n| source.contains(n.as_str()))
}

fn looks_like_barrel_import(source: &str, needles: &[String]) -> bool {
    source
        .lines()
        .filter(|line| line.contains("import") || line.contains("from"))
        .any(|line| could_have_barrel_import(line, needles))
}

fn is_candidate_file(entry: &DirEntry, root_dir: &Path, matcher: Option<&GlobMatcher>) -> bool {
    if !entry.file_type().is_some_and(|ft| ft.is_file()) {
        return false;
    }
    let path = entry.path();
    let ext = path.extension().and_then(|e| e.to_str());
    if !matches!(
        ext,
        Some("ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs")
    ) {
        return false;
    }
    if path
        .file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.ends_with(".d"))
    {
        return false;
    }
    let Some(matcher) = matcher else {
        return true;
    };
    let rel = path.strip_prefix(root_dir).unwrap_or(path);
    matcher.is_match(rel)
}

/// One line per import in `source`: what the resolver made of its specifier.
fn specifier_outcomes(file: &Path, source: &str, resolver: &ModuleResolver) -> String {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, source_type(file)).parse();

    let mut out = String::new();
    if parsed.panicked || !parsed.errors.is_empty() {
        out.push_str("  has syntax errors\n");
    }
    let sources = parsed.program.body.iter().filter_map(|stmt| match stmt {
        Statement::ImportDeclaration(decl) => Some(&decl.source),
        Statement::ExportNamedDeclaration(decl) => decl.source.as_ref(),
        Statement::ExportAllDeclaration(decl) => Some(&decl.source),
        _ => None,
    });
    for specifier in sources.map(|source| source.value.as_str()) {
        let outcome = match resolver.try_resolve(specifier, file) {
            Ok(path) => path.display().to_string(),
            Err(err) => err.to_string(),
        };
        out.push_str(&format!("  '{specifier}' -> {outcome}\n"));
    }
    out
}

/// `None` when the file imports the barrel but has syntax errors: its spans
/// can't be trusted.
fn extract_barrel_statements(
    file: &Path,
    source: &str,
    barrel_path: &Path,
    resolver: &ModuleResolver,
    needles: &[String],
) -> Option<Vec<BarrelImportStatement>> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, source_type(file)).parse();

    if parsed.panicked {
        // There is no syntax tree to ask, so go by the text.
        return (!looks_like_barrel_import(source, needles)).then(Vec::new);
    }
    let statements: Vec<_> = parsed
        .program
        .body
        .iter()
        .filter_map(barrel_statement)
        .filter(|(specifier, _)| is_barrel_import(specifier, file, resolver, barrel_path))
        .map(|(specifier, statement)| BarrelImportStatement {
            explicit_extension: explicit_extension(specifier, barrel_path),
            ..statement
        })
        .collect();
    (parsed.errors.is_empty() || statements.is_empty()).then_some(statements)
}

/// The specifier and shape of a statement that pulls names from a module.
/// `None` for the rest, including `import './x'`, which names nothing.
fn barrel_statement<'a>(stmt: &'a Statement<'a>) -> Option<(&'a str, BarrelImportStatement)> {
    let (source, type_only, imports, reexport) = match stmt {
        Statement::ImportDeclaration(decl) => {
            let imports = extract_specifiers(decl);
            if imports.is_empty() {
                return None;
            }
            (&decl.source, decl.import_kind.is_type(), imports, None)
        }
        Statement::ExportNamedDeclaration(decl) => {
            let names: Vec<_> = decl.specifiers.iter().map(|s| s.local.name()).collect();
            let type_only = decl.export_kind.is_type();
            let type_prefix = if type_only { "type " } else { "" };
            let text = format!("export {type_prefix}{{ {} }}", names.join(", "));
            (decl.source.as_ref()?, type_only, Vec::new(), Some(text))
        }
        Statement::ExportAllDeclaration(decl) => {
            let type_only = decl.export_kind.is_type();
            let type_prefix = if type_only { "type " } else { "" };
            let text = match &decl.exported {
                Some(name) => format!("export {type_prefix}* as {}", name.name()),
                None => format!("export {type_prefix}*"),
            };
            (&decl.source, type_only, Vec::new(), Some(text))
        }
        _ => return None,
    };
    let statement = BarrelImportStatement {
        span: stmt.span(),
        specifier_span: source.span,
        type_only,
        relative: is_relative_specifier(&source.value),
        explicit_extension: None,
        imports,
        reexport,
    };
    Some((source.value.as_str(), statement))
}

/// Only counts when the specifier names the barrel file, so that an alias
/// like `chart.js` isn't mistaken for a path with an extension.
fn explicit_extension(specifier: &str, barrel_path: &Path) -> Option<String> {
    let specifier = Path::new(specifier);
    if specifier.file_stem() != barrel_path.file_stem() {
        return None;
    }
    Some(specifier.extension()?.to_str()?.to_string())
}

fn is_barrel_import(
    spec: &str,
    from_file: &Path,
    resolver: &ModuleResolver,
    barrel_path: &Path,
) -> bool {
    resolver
        .resolve(spec, from_file)
        .is_some_and(|p| p == barrel_path)
}

fn extract_specifiers(decl: &ImportDeclaration) -> Vec<BarrelImport> {
    let stmt_type_only = decl.import_kind.is_type();
    let Some(specifiers) = &decl.specifiers else {
        return Vec::new();
    };

    specifiers
        .iter()
        .map(|spec| match spec {
            ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => BarrelImport {
                import_name: "default".to_string(),
                local_name: Some(s.local.name.to_string()),
                kind: SymbolKind::Default,
                type_import: stmt_type_only,
                span: s.span,
            },
            ImportDeclarationSpecifier::ImportSpecifier(s) => {
                let imported = s.imported.name();
                let local = s.local.name.as_str();
                BarrelImport {
                    import_name: imported.to_string(),
                    local_name: (local != imported).then(|| local.to_string()),
                    kind: SymbolKind::Named,
                    type_import: stmt_type_only || s.import_kind.is_type(),
                    span: s.span,
                }
            }
            ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => BarrelImport {
                import_name: "*".to_string(),
                local_name: Some(s.local.name.to_string()),
                kind: SymbolKind::Namespace,
                type_import: stmt_type_only,
                span: s.span,
            },
        })
        .collect()
}
