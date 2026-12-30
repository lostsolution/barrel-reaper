//! Small single-purpose cases, each written to a temp project. The larger
//! byte-equal fixtures live in `tests/reaper.rs`.

use std::fs;

use barrel_reaper::imports::find_barrel_imports;
use barrel_reaper::resolver::ModuleResolver;
use barrel_reaper::{Context, ReapError, ReapedFile, reap};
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
            .unwrap()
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
        ("lib/m.ts", "export const a = 1;\nexport { a as default };"),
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
    let mut contents: Vec<_> = reap(&ctx).unwrap().into_iter().map(|f| f.content).collect();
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

// ---------- what surrounds a rewritten import ----------

const LIB: [(&str, &str); 3] = [
    (
        "lib/index.ts",
        "export { a, b } from './m';\nexport { default } from './d';",
    ),
    ("lib/m.ts", "export const a = 1;\nexport const b = 2;"),
    ("lib/d.ts", "export default 1;"),
];

/// Reaps `source` as a consumer of `LIB`.
fn reap_consumer(source: &str) -> ReapedFile {
    let mut files = LIB.to_vec();
    files.push(("app/x.ts", source));
    Project::new(&files).reaped("x.ts")
}

#[test]
fn keeps_what_precedes_the_import() {
    let header = "#!/usr/bin/env node\n// @ts-nocheck\n'use client';\nimport z from 'z';\n";
    let x = reap_consumer(&format!("{header}import {{ a }} from '../lib';\n"));
    assert_eq!(
        x.content,
        format!("{header}import {{ a }} from '../lib/m';\n")
    );
}

#[test]
fn keeps_code_and_comments_sharing_the_line() {
    let x = reap_consumer("import { a } from '../lib'; const x = 1; /* one\ntwo */\n");
    assert_eq!(
        x.content,
        "import { a } from '../lib/m'; const x = 1; /* one\ntwo */\n"
    );
}

#[test]
fn rewrites_two_barrel_imports_on_one_line() {
    let x = reap_consumer("import { a } from '../lib'; import { b } from '../lib';");
    assert_eq!(
        x.content,
        "import { a } from '../lib/m'; import { b } from '../lib/m';"
    );
}

#[test]
fn keeps_crlf_line_endings() {
    let x = reap_consumer("import { a, b } from '../lib';\r\nvoid a;\r\n");
    assert_eq!(
        x.content,
        "import { a } from '../lib/m';\r\nimport { b } from '../lib/m';\r\nvoid a;\r\n",
    );
}

// ---------- barrel usages that can't be fully rewritten ----------

#[test]
fn keeps_namespace_next_to_a_rewritten_default() {
    let x = reap_consumer("import D, * as Ns from \"../lib\";\n");
    assert_eq!(
        x.content,
        "import D from '../lib/d';\nimport * as Ns from \"../lib\";\n"
    );
    assert_eq!(x.skipped, ["import * as Ns"]);
}

#[test]
fn narrowed_import_keeps_unresolved_specifiers_as_written() {
    let x = reap_consumer("import D, { a, type T, u as v } from \"../lib\"\nvoid a;\n");
    assert_eq!(
        x.content,
        "import D from '../lib/d';\nimport { a } from '../lib/m';\nimport { type T, u as v } from \"../lib\"\nvoid a;\n",
    );
    assert_eq!(x.unresolved, ["T", "u"]);
}

#[test]
fn narrowed_type_import_stays_a_type_import() {
    let x = reap_consumer("import type { a, T } from '../lib';\n");
    assert_eq!(
        x.content,
        "import type { a } from '../lib/m';\nimport type { T } from '../lib';\n",
    );
}

#[test]
fn reports_namespace_imports_and_reexports_without_touching_them() {
    let source = "import * as Lib from '../lib';\nexport { a, b as c } from '../lib';\nexport * from '../lib';\nexport type { a } from '../lib';\n";
    let x = reap_consumer(source);
    assert_eq!(x.content, source);
    assert_eq!(x.imports_rewritten, 0);
    assert_eq!(
        x.skipped,
        [
            "import * as Lib",
            "export { a, b }",
            "export *",
            "export type { a }"
        ]
    );
}

#[test]
fn ignores_side_effect_imports() {
    let mut files = LIB.to_vec();
    files.push(("app/x.ts", "import '../lib';\n"));
    assert!(reap(&Project::new(&files).context()).unwrap().is_empty());
}

#[test]
fn does_not_make_a_module_import_itself() {
    let p = Project::new(&[
        ("lib/index.ts", "export * from './m';\nexport * from './n';"),
        (
            "lib/m.ts",
            "import { m, n } from '../lib';\nexport const m = 1;",
        ),
        ("lib/n.ts", "export const n = 1;"),
    ]);
    let m = p.reaped("m.ts");
    assert_eq!(
        m.content,
        "import { n } from './n';\nimport { m } from '../lib';\nexport const m = 1;",
    );
    assert_eq!(m.unresolved, ["m"]);
}

// ---------- finding consumers and resolving modules ----------

#[test]
fn finds_consumers_inside_the_barrel_directory() {
    let mut files = LIB.to_vec();
    files.extend([
        ("lib/dot.ts", "import { a } from '.';"),
        ("lib/file.ts", "import { a } from './index';"),
        ("lib/sub/up.ts", "import { a } from '..';"),
        ("lib/sub/up-file.ts", "import { a } from '../index';"),
    ]);
    let p = Project::new(&files);
    assert_eq!(p.reaped("dot.ts").content, "import { a } from './m';");
    assert_eq!(p.reaped("file.ts").content, "import { a } from './m';");
    assert_eq!(p.reaped("up.ts").content, "import { a } from '../m';");
    assert_eq!(p.reaped("up-file.ts").content, "import { a } from '../m';");
}

#[test]
fn finds_consumers_of_a_barrel_not_named_index() {
    let p = Project::new(&[
        ("lib/barrel.ts", "export * from './m';"),
        ("lib/m.ts", "export const a = 1;"),
        ("lib/x.ts", "import { a } from './barrel';"),
    ]);
    let ctx = Context {
        barrel_file: p.dir.path().join("lib/barrel.ts"),
        ..p.context()
    };
    assert_eq!(reap(&ctx).unwrap()[0].content, "import { a } from './m';");
}

#[test]
fn alias_may_end_with_a_slash() {
    let mut files = LIB.to_vec();
    files.push(("app/x.ts", "import { a } from '@lib';"));
    let mut p = Project::new(&files).aliased();
    p.alias = Some("@lib/".to_string());
    assert_eq!(p.reaped("x.ts").content, "import { a } from '@lib/m';");
}

#[test]
fn js_specifiers_resolve_to_typescript_and_keep_an_extension() {
    let p = Project::new(&[
        (
            "lib/index.ts",
            "export * from './m.js';\nexport * from './n.mjs';",
        ),
        ("lib/m.ts", "export const a = 1;"),
        ("lib/n.mts", "export const n = 1;"),
        ("app/x.mts", "import { a, n } from '../lib/index.js';\n"),
        ("app/y.ts", "import { a, n } from '../lib/index.ts';\n"),
        ("app/z.ts", "import { a, n } from '../lib';\n"),
    ]);
    let reaped = |ext: &str| {
        format!("import {{ a }} from '../lib/m{ext}';\nimport {{ n }} from '../lib/n.mjs';\n")
    };
    assert_eq!(p.reaped("x.mts").content, reaped(".js"));
    assert_eq!(p.reaped("y.ts").content, reaped(".ts"));
    assert_eq!(p.reaped("z.ts").content, reaped(""));
}

#[test]
fn only_script_extensions_are_dropped() {
    let p = Project::new(&[
        (
            "lib/index.ts",
            "export { default as data } from './data.json';\nexport * from './types';",
        ),
        ("lib/data.json", "{}"),
        ("lib/types.d.ts", "export type T = string;"),
        ("app/x.ts", "import { data, type T } from '../lib';\n"),
    ]);
    assert_eq!(
        p.reaped("x.ts").content,
        "import data from '../lib/data.json';\nimport type { T } from '../lib/types';\n",
    );
}

/// A workspace package: linked into `node_modules`, and only reachable through
/// conditional `exports`.
#[cfg(unix)]
fn reap_linked_package(exports: &str) -> ReapedFile {
    let manifest = format!(r#"{{"name":"@s/lib","exports":{exports}}}"#);
    let p = Project::new(&[
        ("packages/lib/package.json", manifest.as_str()),
        ("packages/lib/src/index.ts", "export * from './m';"),
        ("packages/lib/src/m.ts", "export const a = 1;"),
        ("node_modules/@s/.keep", ""),
        ("app/x.ts", "import { a } from '@s/lib';\n"),
    ]);
    let root = p.dir.path();
    std::os::unix::fs::symlink(root.join("packages/lib"), root.join("node_modules/@s/lib"))
        .unwrap();
    let ctx = Context {
        barrel_file: root.join("packages/lib/src/index.ts"),
        barrel_alias: Some("@s/lib".to_string()),
        ..p.context()
    };
    reap(&ctx).unwrap().remove(0)
}

#[cfg(unix)]
#[test]
fn rewrites_imports_of_a_linked_package() {
    let x = reap_linked_package(r#"{".":{"types":"./src/index.ts"},"./*":{"types":"./src/*.ts"}}"#);
    assert_eq!(x.content, "import { a } from '@s/lib/m';\n");
}

#[cfg(unix)]
#[test]
fn keeps_barrel_import_when_the_package_hides_its_files() {
    let x = reap_linked_package(r#"{".":{"types":"./src/index.ts"}}"#);
    assert_eq!(x.content, "import { a } from '@s/lib';\n");
    assert_eq!(x.unresolved, ["a"]);
}

/// `@lib` is only mapped for `app`. Files elsewhere use relative imports and
/// must get relative paths back.
#[test]
fn relative_consumer_without_the_alias_gets_a_relative_path() {
    let mut files = LIB.to_vec();
    files.extend([
        ("lib/x.ts", "import { a } from '.';"),
        ("other/y.ts", "import { a } from '../lib';"),
    ]);
    let mut p = Project::new(&files);
    p.alias = Some("@lib".to_string());
    assert_eq!(p.reaped("x.ts").content, "import { a } from './m';");
    assert_eq!(p.reaped("y.ts").content, "import { a } from '../lib/m';");
}

#[test]
fn finds_consumers_that_never_mention_the_barrel_directory() {
    let p = Project::new(&[
        (
            "tsconfig.json",
            r#"{"compilerOptions":{"baseUrl":"./pkg/src"}}"#,
        ),
        ("pkg/package.json", r#"{"main":"./src/barrel.ts"}"#),
        ("pkg/src/barrel.ts", "export * from './m';"),
        ("pkg/src/m.ts", "export const a = 1;"),
        ("app/base-url.ts", "import { a } from 'barrel';"),
        ("app/main.ts", "import { a } from '../pkg';"),
    ]);
    let ctx = Context {
        barrel_file: p.dir.path().join("pkg/src/barrel.ts"),
        ..p.context()
    };
    let contents: Vec<_> = reap(&ctx).unwrap().into_iter().map(|f| f.content).collect();
    assert_eq!(contents, ["import { a } from '../pkg/src/m';"; 2]);
}

/// Two packages with the same `src/index.ts` suffix must not be confused.
#[test]
fn does_not_match_another_package_with_the_same_layout() {
    let p = Project::new(&[
        ("one/lib/index.ts", "export const a = 1;"),
        ("two/lib/index.ts", "export const a = 1;"),
        ("two/x.ts", "import { a } from './lib';"),
    ]);
    let ctx = Context {
        barrel_file: p.dir.path().join("one/lib/index.ts"),
        ..p.context()
    };
    assert!(reap(&ctx).unwrap().is_empty());
}

// ---------- errors ----------

#[test]
fn invalid_glob_is_an_error() {
    let p = Project::new(&LIB);
    let ctx = Context {
        search_glob: Some("app/{a,b".to_string()),
        ..p.context()
    };
    assert!(matches!(reap(&ctx), Err(ReapError::SearchGlob(_))));
}

#[test]
fn unusable_barrel_is_an_error() {
    let p = Project::new(&[("lib/index.ts", "export const = ;"), ("lib/dir/m.ts", "")]);
    assert!(matches!(
        reap(&p.context()),
        Err(ReapError::BarrelSyntax(_))
    ));

    fs::write(p.dir.path().join("lib/index.ts"), "").unwrap();
    assert!(matches!(reap(&p.context()), Err(ReapError::NoExports(_))));

    let ctx = Context {
        barrel_file: p.dir.path().join("lib/dir"),
        ..p.context()
    };
    assert!(matches!(reap(&ctx), Err(ReapError::BarrelFile(..))));
}

#[test]
fn file_with_syntax_errors_is_reported_and_left_alone() {
    let source = "import { a } from '../lib';\nconst = ;\n";
    let x = reap_consumer(source);
    assert!(x.syntax_error);
    assert_eq!(x.content, source);
}

/// Both a file the parser gives up on and one it recovers from.
#[test]
fn syntax_errors_unrelated_to_the_barrel_are_not_reported() {
    let mut files = LIB.to_vec();
    files.extend([
        ("app/gives-up.ts", "// about lib\nconst = ;\n"),
        ("app/recovers.ts", "// about lib\nlet a; let a;\n"),
        ("lib/broken.ts", "const = ;\n"),
    ]);
    let p = Project::new(&files);
    assert!(reap(&p.context()).unwrap().is_empty());
}

#[test]
fn broken_consumers_are_not_listed_as_barrel_imports() {
    let mut files = LIB.to_vec();
    files.push(("app/x.ts", "import { a } from '../lib';\nconst = ;\n"));
    let p = Project::new(&files);
    let infos = find_barrel_imports(&p.context(), &ModuleResolver::new()).unwrap();
    assert!(infos.is_empty());
}

#[test]
fn jsx_in_a_js_file_is_not_a_syntax_error() {
    let mut files = LIB.to_vec();
    files.push((
        "app/x.js",
        "import { a } from '../lib';\nexport const X = () => <a />;\n",
    ));
    let x = Project::new(&files).reaped("x.js");
    assert!(!x.syntax_error);
    assert_eq!(x.imports_rewritten, 1);
}

#[test]
fn results_are_sorted_by_path() {
    let names: Vec<String> = (0..50).map(|i| format!("app/{i:02}.ts")).collect();
    let mut files = LIB.to_vec();
    files.extend(
        names
            .iter()
            .map(|n| (n.as_str(), "import { a } from '../lib';")),
    );
    let paths: Vec<_> = reap(&Project::new(&files).context())
        .unwrap()
        .into_iter()
        .map(|f| f.file_path)
        .collect();
    assert_eq!(paths.len(), 50);
    assert!(paths.is_sorted());
}
