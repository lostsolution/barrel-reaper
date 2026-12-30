use std::path::PathBuf;
use std::{fmt, fs, io};

#[cfg(feature = "cli")]
pub mod cli;
pub mod exports;
pub mod imports;
pub mod path;
pub mod reaper;
pub mod resolver;

use crate::exports::collect_exports;
use crate::imports::walk_barrel_candidates;
use crate::resolver::ModuleResolver;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolKind {
    Default,
    Named,
    /// The whole module: `* as ns`.
    Namespace,
}

pub struct Context {
    pub barrel_file: PathBuf,
    pub barrel_alias: Option<String>,
    pub search_glob: Option<String>,
    pub root_dir: PathBuf,
    pub dry_run: bool,
    /// Emit per-stage counts and per-file miss diagnostics to stderr.
    pub debug: bool,
}

impl Context {
    /// The alias without a trailing slash, so `@lib/` works like `@lib`.
    pub(crate) fn alias(&self) -> Option<&str> {
        self.barrel_alias
            .as_deref()
            .map(|a| a.trim_end_matches('/'))
    }
}

pub struct ReapedFile {
    pub file_path: PathBuf,
    pub content: String,
    pub imports_rewritten: usize,
    /// Names imported from the barrel that weren't found in its exports.
    /// Callers (CLI, editor integrations) surface these as diagnostics.
    pub unresolved: Vec<String>,
    /// Barrel usages that are never rewritten, such as `import * as Lib` and
    /// `export { Foo }`. The file still depends on the barrel through them.
    pub skipped: Vec<String>,
    /// The file imports the barrel but doesn't parse, so it was left alone.
    pub syntax_error: bool,
    /// The rewrite is in `content` but couldn't be saved.
    pub write_error: Option<io::Error>,
}

/// A problem that stops the whole run. Problems with a single consumer are
/// reported on its `ReapedFile` instead.
#[derive(Debug)]
pub enum ReapError {
    BarrelFile(PathBuf, io::Error),
    /// Exports read from a file that doesn't parse would be incomplete.
    BarrelSyntax(PathBuf),
    /// Empty, or re-exporting only modules that don't resolve.
    NoExports(PathBuf),
    RootDir(PathBuf, io::Error),
    SearchGlob(globset::Error),
}

impl fmt::Display for ReapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BarrelFile(path, err) => {
                write!(f, "cannot read barrel file {}: {err}", path.display())
            }
            Self::BarrelSyntax(path) => {
                write!(f, "syntax errors in barrel file {}", path.display())
            }
            Self::NoExports(path) => write!(f, "no exports found in {}", path.display()),
            Self::RootDir(path, err) => {
                write!(f, "cannot read root directory {}: {err}", path.display())
            }
            Self::SearchGlob(err) => write!(f, "invalid search glob: {err}"),
        }
    }
}

impl std::error::Error for ReapError {}

/// Returns the consumers that import the barrel, sorted by path.
pub fn reap(ctx: &Context) -> Result<Vec<ReapedFile>, ReapError> {
    let resolver = ModuleResolver::new();
    let exports = collect_exports(&ctx.barrel_file, ctx, &resolver)?;

    walk_barrel_candidates(ctx, &resolver, |path, source, statements| {
        let Some(statements) = statements else {
            return Some(ReapedFile {
                file_path: path.to_path_buf(),
                content: source.to_string(),
                imports_rewritten: 0,
                unresolved: Vec::new(),
                skipped: Vec::new(),
                syntax_error: true,
                write_error: None,
            });
        };
        let mut result =
            reaper::rewrite(path.to_path_buf(), source, &statements, &exports, &resolver);
        // Only write when something actually changed. Files with zero
        // rewrites are still returned (for their diagnostics).
        if !ctx.dry_run && result.imports_rewritten > 0 {
            result.write_error = fs::write(&result.file_path, &result.content).err();
        }
        Some(result)
    })
}

/// Compiles the README's library example.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctest;
