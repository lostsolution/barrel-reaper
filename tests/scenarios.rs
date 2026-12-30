//! Small single-purpose cases, each written to a temp project. The larger
//! byte-equal fixtures live in `tests/reaper.rs`.

use std::fs;

use barrel_reaper::{Context, ReapedFile, reap};
use tempfile::TempDir;

struct Project {
    dir: TempDir,
    alias: Option<String>,
}

impl Project {
    fn new(files: &[(&str, &str)]) -> Self {
        let dir = TempDir::new().unwrap();
        for (path, content) in files {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        Self { dir, alias: None }
    }

    /// Adds a tsconfig that maps `@lib` to the barrel, and reaps with it.
    fn aliased(mut self) -> Self {
        let tsconfig =
            r#"{"compilerOptions":{"paths":{"@lib":["./lib/index"],"@lib/*":["./lib/*"]}}}"#;
        fs::write(self.dir.path().join("tsconfig.json"), tsconfig).unwrap();
        self.alias = Some("@lib".to_string());
        self
    }

    fn context(&self) -> Context {
        Context {
            barrel_file: self.dir.path().join("lib/index.ts"),
            barrel_alias: self.alias.clone(),
            search_glob: None,
            root_dir: self.dir.path().to_path_buf(),
            dry_run: true,
            debug: false,
        }
    }

    /// The reaped version of `path`. Panics if the file wasn't returned.
    fn reaped(&self, path: &str) -> ReapedFile {
        reap(&self.context())
            .into_iter()
            .find(|f| f.file_path.ends_with(path))
            .unwrap_or_else(|| panic!("{path} was not reaped"))
    }
}

// ---------- which module and name an export comes from ----------

#[test]
fn renamed_reexport_imports_the_original_name() {
    let p = Project::new(&[
        ("lib/index.ts", "export { a as b } from './m';"),
        ("lib/m.ts", "export const a = 1;"),
        ("app/x.ts", "import { b } from '../lib';\n"),
        ("app/y.ts", "import { b as a } from '../lib';\n"),
    ]);
    assert_eq!(
        p.reaped("x.ts").content,
        "import { a as b } from '../lib/m';\n"
    );
    assert_eq!(p.reaped("y.ts").content, "import { a } from '../lib/m';\n");
}

#[test]
fn named_export_published_as_default() {
    let p = Project::new(&[
        ("lib/index.ts", "export { a as default } from './m';"),
        ("lib/m.ts", "export const a = 1;"),
        ("app/x.ts", "import Foo from '../lib';\n"),
    ]);
    assert_eq!(
        p.reaped("x.ts").content,
        "import { a as Foo } from '../lib/m';\n"
    );
}

#[test]
fn local_rename_is_imported_by_its_exported_name() {
    let p = Project::new(&[
        ("lib/index.ts", "export * from './m';"),
        ("lib/m.ts", "const a = 1;\nexport { a as b };"),
        ("app/x.ts", "import { b } from '../lib';\n"),
    ]);
    assert_eq!(p.reaped("x.ts").content, "import { b } from '../lib/m';\n");
}

#[test]
fn namespace_reexport_keeps_type_and_local_name() {
    let p = Project::new(&[
        ("lib/index.ts", "export * as Ns from './m';"),
        ("lib/m.ts", "export const a = 1;"),
        ("app/x.ts", "import { type Ns as Local } from '../lib';\n"),
    ]);
    assert_eq!(
        p.reaped("x.ts").content,
        "import type * as Local from '../lib/m';\n"
    );
}

#[test]
fn local_binding_exported_as_default() {
    let p = Project::new(&[
        ("lib/index.ts", "const foo = 1;\nexport { foo as default };"),
        ("app/x.ts", "import Foo from '../lib';\n"),
    ]);
    assert_eq!(
        p.reaped("x.ts").content,
        "import Foo from '../lib/index';\n"
    );
}

#[test]
fn star_export_does_not_publish_a_default() {
    let p = Project::new(&[
        ("lib/index.ts", "export * from './m';"),
        ("lib/m.ts", "const a = 1;\nexport { a as default };"),
        ("app/x.ts", "import Foo from '../lib';\n"),
    ]);
    let x = p.reaped("x.ts");
    assert_eq!(x.imports_rewritten, 0);
    assert_eq!(x.unresolved, ["default"]);
}

#[test]
fn explicit_export_shadows_star_export() {
    let p = Project::new(&[
        (
            "lib/index.ts",
            "export { a } from './explicit';\nexport * from './star';",
        ),
        ("lib/explicit.ts", "export const a = 1;"),
        ("lib/star.ts", "export const a = 2;"),
        ("app/x.ts", "import { a } from '../lib';\n"),
    ]);
    assert_eq!(
        p.reaped("x.ts").content,
        "import { a } from '../lib/explicit';\n"
    );
}

#[test]
fn collects_destructured_and_typescript_only_declarations() {
    let p = Project::new(&[
        ("lib/index.ts", "export * from './m';"),
        (
            "lib/m.ts",
            "export const { a, b: [c], ...d } = obj;\nexport namespace E {}\nexport import F = E.G;",
        ),
        ("app/x.ts", "import { a, c, d, E, F } from '../lib';\n"),
    ]);
    let x = p.reaped("x.ts");
    assert_eq!(x.unresolved, [""; 0]);
    assert_eq!(x.imports_rewritten, 5);
}

// ---------- targets outside the barrel directory ----------

#[test]
fn star_export_from_outside_the_barrel_uses_a_relative_path() {
    let p = Project::new(&[
        ("lib/index.ts", "export * from '../shared/utils';"),
        ("shared/utils.ts", "export const u = 1;"),
        ("app/x.ts", "import { u } from '@lib';\n"),
    ])
    .aliased();
    assert_eq!(
        p.reaped("x.ts").content,
        "import { u } from '../shared/utils';\n"
    );
}

#[test]
fn package_reexports_keep_the_package_name() {
    let files = [
        (
            "lib/index.ts",
            "export { a } from 'pkg';\nexport * from 'pkg';\nexport { readFile } from 'node:fs';",
        ),
        ("node_modules/pkg/package.json", r#"{"main":"./index.js"}"#),
        ("node_modules/pkg/index.js", "export * from './inner.js';"),
        (
            "node_modules/pkg/inner.js",
            "export const a = 1;\nexport const b = 2;",
        ),
        ("app/x.ts", "import { a, b, readFile } from '../lib';\n"),
    ];
    assert_eq!(
        Project::new(&files).reaped("x.ts").content,
        "import { a } from 'pkg';\nimport { b } from 'pkg';\nimport { readFile } from 'node:fs';\n",
    );
}

/// `~/*` means something different in each package, so copying the barrel's
/// specifier into the consumer would point at the wrong file.
#[test]
fn path_mapping_private_to_the_barrel_becomes_relative() {
    let p = Project::new(&[
        (
            "core/tsconfig.json",
            r#"{"compilerOptions":{"paths":{"~/*":["./*"]}}}"#,
        ),
        (
            "app/tsconfig.json",
            r#"{"compilerOptions":{"paths":{"~/*":["./*"]}}}"#,
        ),
        (
            "core/lib/index.ts",
            "export { u } from '~/utils';\nexport * from '~/star';",
        ),
        ("core/utils.ts", "export const u = 1;"),
        ("core/star.ts", "export * from './inner';"),
        ("core/inner.ts", "export const s = 1;"),
        ("app/utils.ts", "export const other = 1;"),
        ("app/star.ts", "export const other = 1;"),
        ("app/x.ts", "import { u, s } from '../core/lib';\n"),
        ("core/y.ts", "import { u, s } from './lib';\n"),
    ]);
    let ctx = Context {
        barrel_file: p.dir.path().join("core/lib/index.ts"),
        ..p.context()
    };
    let mut contents: Vec<_> = reap(&ctx).into_iter().map(|f| f.content).collect();
    contents.sort();
    assert_eq!(
        contents,
        [
            "import { u } from '../core/utils';\nimport { s } from '../core/star';\n",
            "import { u } from '~/utils';\nimport { s } from '~/star';\n"
        ],
    );
}

#[test]
fn unresolvable_source_is_flagged_in_alias_mode() {
    let p = Project::new(&[
        ("lib/index.ts", "export { x } from './missing';"),
        ("app/x.ts", "import { x } from '@lib';\n"),
    ])
    .aliased();
    let x = p.reaped("x.ts");
    assert_eq!(x.content, "import { x } from '@lib';\n");
    assert_eq!(x.unresolved, ["x"]);
}
