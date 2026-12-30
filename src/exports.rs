use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_parser::Parser;

use crate::path::{barrel_export_path, is_inside, is_relative_specifier, source_type};
use crate::resolver::ModuleResolver;
use crate::{Context, ReapError, SymbolKind};

#[derive(Debug, Clone)]
pub struct BarrelExport {
    /// The name `source_path` exports it under. Differs from the published
    /// name for `export { a as b } from './x'`. Unused for `Namespace`.
    pub imported_name: String,
    pub source_path: String,
    pub kind: SymbolKind,
    pub source_file_path: Option<PathBuf>,
    /// `source_path` is a specifier copied from the barrel (`react`,
    /// `~/utils`) rather than a path derived from `source_file_path`. It may
    /// mean something else, or nothing, from the consumer's side.
    pub verbatim: bool,
}

/// A module the barrel star-exports under a non-relative specifier.
#[derive(Clone, Copy)]
struct Package<'a> {
    specifier: &'a str,
    entry: &'a Path,
}

struct ExportCollector<'a> {
    barrel: &'a Path,
    barrel_dir: &'a Path,
    alias: Option<&'a str>,
    resolver: &'a ModuleResolver,
    exports: HashMap<String, BarrelExport>,
    visited: HashSet<PathBuf>,
}

impl<'a> ExportCollector<'a> {
    /// Visits explicit exports before `export *`, and the first writer of a
    /// name wins: in ESM an explicit export always shadows a star export.
    ///
    /// `package` is set below an `export * from 'pkg'`. Everything found there
    /// is imported from `pkg` itself, never from the package's inner files.
    /// `~/utils` counts too: `reaper` checks what it means to each consumer.
    fn collect(&mut self, file: &Path, package: Option<Package>) {
        if !self.visited.insert(file.to_path_buf()) {
            return;
        }

        if let Ok(source) = fs::read_to_string(file) {
            self.collect_source(&source, file, package);
        }
    }

    /// Returns whether `source` parsed without errors.
    fn collect_source(&mut self, source: &str, file: &Path, package: Option<Package>) -> bool {
        let allocator = Allocator::default();
        let parsed = Parser::new(&allocator, source, source_type(file)).parse();

        let mut stars = Vec::new();
        for stmt in &parsed.program.body {
            match stmt {
                Statement::ExportAllDeclaration(decl) => match &decl.exported {
                    Some(name) => {
                        let ns = self.reexport(decl.source.value.as_str(), file);
                        self.publish(name.name().as_str(), ns, file, package);
                    }
                    None => stars.push(decl.source.value.as_str()),
                },
                Statement::ExportNamedDeclaration(decl) => {
                    self.collect_named(decl, file, package);
                }
                Statement::ExportDefaultDeclaration(_) => {
                    let default = BarrelExport {
                        imported_name: "default".to_string(),
                        kind: SymbolKind::Default,
                        ..self.local_export(file)
                    };
                    self.publish("default", default, file, package);
                }
                _ => {}
            }
        }

        for specifier in stars {
            let Some(target) = self.resolver.resolve(specifier, file) else {
                continue;
            };
            let enters_package =
                !is_relative_specifier(specifier) && !is_inside(&target, self.barrel_dir);
            let entered = enters_package.then_some(Package {
                specifier,
                entry: &target,
            });
            self.collect(&target, package.or(entered));
        }

        !parsed.panicked && parsed.errors.is_empty()
    }

    fn collect_named(
        &mut self,
        decl: &ExportNamedDeclaration,
        file: &Path,
        package: Option<Package>,
    ) {
        if let Some(declaration) = &decl.declaration {
            for name in declaration_names(declaration) {
                let export = BarrelExport {
                    imported_name: name.clone(),
                    ..self.local_export(file)
                };
                self.publish(&name, export, file, package);
            }
            return;
        }

        // Without a `from`, `export { foo as bar };` republishes a local or
        // imported binding. Point at the current file, which exports `bar`,
        // and let TS follow any further re-export chain.
        let from = decl
            .source
            .as_ref()
            .map(|source| self.reexport(source.value.as_str(), file));
        for spec in &decl.specifiers {
            let (base, imported) = match &from {
                Some(base) => (base.clone(), spec.local.name()),
                None => (self.local_export(file), spec.exported.name()),
            };
            let export = BarrelExport {
                imported_name: imported.to_string(),
                kind: if imported == "default" {
                    SymbolKind::Default
                } else {
                    SymbolKind::Named
                },
                ..base
            };
            self.publish(spec.exported.name().as_str(), export, file, package);
        }
    }

    fn publish(&mut self, name: &str, export: BarrelExport, file: &Path, package: Option<Package>) {
        // `export *` never re-exports a default.
        if name == "default" && file != self.barrel {
            return;
        }
        let export = match package {
            Some(package) => BarrelExport {
                imported_name: name.to_string(),
                source_path: package.specifier.to_string(),
                kind: SymbolKind::Named,
                source_file_path: Some(package.entry.to_path_buf()),
                verbatim: true,
            },
            None => export,
        };
        self.exports.entry(name.to_string()).or_insert(export);
    }

    /// An export that lives in `file` itself. Callers fill in the name.
    fn local_export(&self, file: &Path) -> BarrelExport {
        BarrelExport {
            imported_name: String::new(),
            source_path: if is_inside(file, self.barrel_dir) {
                barrel_export_path(file, self.barrel_dir, self.alias)
            } else {
                // Placeholder: relative paths are re-rendered per consumer.
                "./".to_string()
            },
            kind: SymbolKind::Named,
            source_file_path: Some(file.to_path_buf()),
            verbatim: false,
        }
    }

    /// The module behind `from 'specifier'` in `file`, as a namespace. Callers
    /// narrow it to a single name when they need one.
    fn reexport(&self, specifier: &str, file: &Path) -> BarrelExport {
        let namespace = BarrelExport {
            imported_name: String::new(),
            source_path: specifier.to_string(),
            kind: SymbolKind::Namespace,
            source_file_path: None,
            verbatim: !is_relative_specifier(specifier),
        };
        match self.resolver.resolve(specifier, file) {
            Some(target) if !namespace.verbatim || is_inside(&target, self.barrel_dir) => {
                BarrelExport {
                    kind: SymbolKind::Namespace,
                    ..self.local_export(&target)
                }
            }
            source_file_path => BarrelExport {
                source_file_path,
                ..namespace
            },
        }
    }
}

fn declaration_names(decl: &Declaration) -> Vec<String> {
    let id = match decl {
        Declaration::VariableDeclaration(v) => {
            return v
                .declarations
                .iter()
                .flat_map(|d| d.id.get_binding_identifiers())
                .map(|id| id.name.to_string())
                .collect();
        }
        Declaration::FunctionDeclaration(f) => f.id.as_ref(),
        Declaration::ClassDeclaration(c) => c.id.as_ref(),
        Declaration::TSTypeAliasDeclaration(t) => Some(&t.id),
        Declaration::TSInterfaceDeclaration(i) => Some(&i.id),
        Declaration::TSEnumDeclaration(e) => Some(&e.id),
        Declaration::TSImportEqualsDeclaration(i) => Some(&i.id),
        Declaration::TSModuleDeclaration(m) => match &m.id {
            TSModuleDeclarationName::Identifier(id) => Some(id),
            TSModuleDeclarationName::StringLiteral(_) => None,
        },
        Declaration::TSGlobalDeclaration(_) => None,
    };
    id.map(|id| id.name.to_string()).into_iter().collect()
}

pub fn collect_exports(
    barrel_file: &Path,
    ctx: &Context,
    resolver: &ModuleResolver,
) -> Result<HashMap<String, BarrelExport>, ReapError> {
    let unreadable = |err| ReapError::BarrelFile(barrel_file.to_path_buf(), err);
    let barrel = dunce::canonicalize(barrel_file).map_err(unreadable)?;
    let source = fs::read_to_string(&barrel).map_err(unreadable)?;

    let barrel_dir = barrel.parent().unwrap_or(Path::new("")).to_path_buf();

    let mut collector = ExportCollector {
        barrel: &barrel,
        barrel_dir: &barrel_dir,
        alias: ctx.alias(),
        resolver,
        exports: HashMap::new(),
        visited: HashSet::from([barrel.clone()]),
    };

    if !collector.collect_source(&source, &barrel, None) {
        return Err(ReapError::BarrelSyntax(barrel));
    }
    if collector.exports.is_empty() {
        return Err(ReapError::NoExports(barrel));
    }
    Ok(collector.exports)
}
