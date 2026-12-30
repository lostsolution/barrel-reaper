//! Run with:  cargo test --test typecheck -- --ignored
//!
//! Byte-equality can't tell whether an `.expected` file is valid TypeScript.
//! This runs `tsc` on the fixtures with each `.expected` in place of its consumer. Needs `npx`
//! and network access, hence `#[ignore]`.

use std::fs;
use std::path::Path;
use std::process::Command;

/// Directory, extra tsconfig `paths`.
const PROJECTS: &[(&str, &str)] = &[
    (
        "full-suite",
        r#""@barrel":["./barrel/index"],"@barrel/*":["./barrel/*"]"#,
    ),
    (
        "nested-reexports",
        r#""@barrel":["./barrel/index"],"@barrel/*":["./barrel/*"]"#,
    ),
    ("chained", ""),
    ("mixed", ""),
    (
        "monorepo",
        r#""@core":["./packages/core/src/index"],"@core/*":["./packages/core/src/*"]"#,
    ),
];

#[test]
#[ignore = "needs npx and network access"]
fn expected_output_type_checks() {
    let tmp = tempfile::TempDir::new().unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");

    let mut configs = Vec::new();
    for (project, paths) in PROJECTS {
        let root = tmp.path().join(project);
        copy_expected(&fixtures.join(project), &root);
        let config = root.join("tsconfig.check.json");
        fs::write(
            &config,
            format!(
                r#"{{"compilerOptions":{{"noEmit":true,"strict":true,"skipLibCheck":true,"types":[],"target":"esnext","module":"esnext","moduleResolution":"bundler","paths":{{{paths}}}}},"include":["**/*.ts"]}}"#
            ),
        )
        .unwrap();
        configs.push(config);
    }

    for config in configs {
        let output = Command::new("npx")
            .args(["--yes", "-p", "typescript@5.9", "tsc", "-p"])
            .arg(&config)
            .output()
            .expect("npx is required");
        assert!(
            output.status.success(),
            "{}:\n{}{}",
            config.display(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
    }
}

/// Copies `.ts` sources, taking each consumer's content from its `.expected`.
fn copy_expected(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let path = entry.unwrap().path();
        let target = dst.join(path.file_name().unwrap());
        if path.is_dir() {
            copy_expected(&path, &target);
        } else if path.extension().is_some_and(|ext| ext == "ts") {
            let expected = path.with_extension("expected");
            let from = if expected.exists() { &expected } else { &path };
            fs::copy(from, target).unwrap();
        }
    }
}
