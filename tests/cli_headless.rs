use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use tempfile::TempDir;

fn fixture_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn copy_dir(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let ty = entry.file_type().unwrap();
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[test]
fn dry_run_does_not_touch_files() {
    let tmp = TempDir::new().unwrap();
    copy_dir(
        &fixture_root().join("full-suite"),
        &tmp.path().join("full-suite"),
    );

    let consumer = tmp.path().join("full-suite/via-alias/consumer.ts");
    let before = fs::read_to_string(&consumer).unwrap();

    let output = Command::cargo_bin("barrel-reaper")
        .unwrap()
        .args([
            "-b",
            "full-suite/barrel/index.ts",
            "-g",
            "full-suite/via-alias/**",
            "-a",
            "@barrel",
            "-d",
            "--root-dir",
        ])
        .arg(tmp.path())
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let after = fs::read_to_string(&consumer).unwrap();
    assert_eq!(before, after, "dry-run must not modify files");

    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("would reap"), "stderr was: {stderr}");
}

#[test]
fn write_mode_produces_expected_output() {
    let tmp = TempDir::new().unwrap();
    copy_dir(
        &fixture_root().join("full-suite"),
        &tmp.path().join("full-suite"),
    );

    let output = Command::cargo_bin("barrel-reaper")
        .unwrap()
        .args([
            "-b",
            "full-suite/barrel/index.ts",
            "-g",
            "full-suite/via-alias/**",
            "-a",
            "@barrel",
            "--root-dir",
        ])
        .arg(tmp.path())
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let actual = fs::read_to_string(tmp.path().join("full-suite/via-alias/consumer.ts")).unwrap();
    let expected =
        fs::read_to_string(fixture_root().join("full-suite/via-alias/consumer.expected")).unwrap();
    assert_eq!(actual, expected);
}

#[test]
fn missing_barrel_file_errors_clean() {
    let output = Command::cargo_bin("barrel-reaper")
        .unwrap()
        .args(["-b", "nonexistent.ts", "-g", "src/**"])
        .output()
        .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("cannot read barrel file"),
        "stderr was: {stderr}"
    );
}

/// Runs the binary on a small project and returns `(success, stderr)`.
fn run(root: &Path, args: &[&str]) -> (bool, String) {
    let output = Command::cargo_bin("barrel-reaper")
        .unwrap()
        .args(args)
        .arg("--root-dir")
        .arg(root)
        .output()
        .unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    (output.status.success(), stderr)
}

fn small_project() -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (path, content) in [
        ("lib/index.ts", "export { a } from './m';"),
        ("lib/m.ts", "export const a = 1;"),
        ("app/ok.ts", "import { a } from '../lib';\n"),
        (
            "app/partial.ts",
            "import { a, nope } from '../lib';\nexport * from '../lib';\n",
        ),
        ("app/effect.ts", "import '../lib';\n"),
        (
            "app/miss.ts",
            "import { a } from '../lib/gone';\nimport { b } from '../lib/m';\n",
        ),
    ] {
        let path = tmp.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
    tmp
}

#[test]
fn verbose_relative_run_lists_files_and_warnings_in_order() {
    let tmp = small_project();
    let (ok, stderr) = run(tmp.path(), &["-b", "lib/index.ts", "-v"]);
    assert!(ok);
    let lines: Vec<_> = stderr.lines().collect();
    assert_eq!(lines[..2], ["reaped: app/ok.ts", "reaped: app/partial.ts"]);
    assert!(lines[2].starts_with("warning: app/partial.ts: could not rewrite 'nope'"));
    assert!(lines[3].starts_with("warning: app/partial.ts: `export *` still uses the barrel"));
    assert!(lines[4].starts_with("reaped 2 files · 2 imports rewritten · 2 warnings"));
    let written = fs::read_to_string(tmp.path().join("app/ok.ts")).unwrap();
    assert_eq!(written, "import { a } from '../lib/m';\n");
}

#[test]
fn debug_prints_the_outcome_of_each_specifier() {
    let tmp = small_project();
    let (ok, stderr) = run(tmp.path(), &["-b", "lib/index.ts", "-d", "--debug"]);
    assert!(ok);
    assert!(
        stderr.contains("debug skipped: app/miss.ts\n  '../lib/gone' -> "),
        "{stderr}"
    );
    assert!(stderr.contains("lib/m.ts\n"), "{stderr}");
    assert!(
        stderr.contains("debug skipped: app/effect.ts\n  '../lib' -> "),
        "{stderr}"
    );
    assert!(stderr.contains("debug: walked "), "{stderr}");
}

#[test]
fn bad_arguments_fail_without_touching_files() {
    let tmp = small_project();
    for (args, message) in [
        (
            &["-b", "lib/index.ts", "-g", "app/{a"][..],
            "invalid search glob",
        ),
        (&["-b", "lib"][..], "cannot read barrel file"),
    ] {
        let (ok, stderr) = run(tmp.path(), args);
        assert!(!ok);
        assert!(stderr.contains(message), "{stderr}");
    }
    let (ok, stderr) = run(&tmp.path().join("gone"), &["-b", "lib/index.ts"]);
    assert!(!ok);
    assert!(stderr.contains("cannot read root directory"), "{stderr}");
    let untouched = fs::read_to_string(tmp.path().join("app/ok.ts")).unwrap();
    assert_eq!(untouched, "import { a } from '../lib';\n");
}

#[test]
fn write_failure_is_reported_and_fails_the_run() {
    let tmp = small_project();
    let locked = tmp.path().join("app/ok.ts");
    let mut permissions = fs::metadata(&locked).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&locked, permissions).unwrap();

    let (ok, stderr) = run(tmp.path(), &["-b", "lib/index.ts"]);
    assert!(!ok);
    assert!(
        stderr.contains("error: app/ok.ts: could not write"),
        "{stderr}"
    );
    assert!(stderr.contains("reaped 1 file "), "{stderr}");
}
