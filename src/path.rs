use std::path::{MAIN_SEPARATOR, Path};

use oxc_span::SourceType;

pub fn barrel_export_path(file: &Path, barrel_dir: &Path, alias: Option<&str>) -> String {
    let rel = file.strip_prefix(barrel_dir).unwrap_or(file);
    format!("{}/{}", alias.unwrap_or("."), extensionless(rel))
}

/// `path` the way an import without an extension names it. `.mts` and `.cts`
/// have no such form, and other files (`data.json`) keep their full name.
fn extensionless(path: &Path) -> String {
    let path = path.to_string_lossy().replace(MAIN_SEPARATOR, "/");
    for (suffix, replacement) in [
        (".d.ts", ""),
        (".d.mts", ".mjs"),
        (".d.cts", ".cjs"),
        (".mts", ".mjs"),
        (".cts", ".cjs"),
        (".ts", ""),
        (".tsx", ""),
        (".js", ""),
        (".jsx", ""),
    ] {
        if let Some(stem) = path.strip_suffix(suffix) {
            return format!("{stem}{replacement}");
        }
    }
    path
}

/// What to append to an extensionless path to `target` when the consumer spells
/// extensions out, as in `../lib/index.js`. NodeNext requires them.
pub fn explicit_suffix(target: &Path, consumer_extension: &str) -> &'static str {
    let name = target.to_string_lossy();
    let writes_ts = matches!(consumer_extension, "ts" | "tsx" | "mts" | "cts");
    match target.extension().and_then(|e| e.to_str()) {
        Some("ts") if writes_ts && !name.ends_with(".d.ts") => ".ts",
        Some("tsx") if writes_ts => ".tsx",
        Some("ts" | "tsx" | "js") => ".js",
        Some("jsx") => ".jsx",
        _ => "",
    }
}

/// How to parse `file`. Plain `.js` may contain JSX, as in many React projects.
pub fn source_type(file: &Path) -> SourceType {
    let detected = SourceType::from_path(file).unwrap_or_default();
    if detected.is_javascript() {
        detected.with_jsx(true)
    } else {
        detected
    }
}

/// Whether `file` belongs to `dir`'s own sources, as opposed to a package
/// installed below it.
pub fn is_inside(file: &Path, dir: &Path) -> bool {
    file.strip_prefix(dir)
        .is_ok_and(|rel| !in_node_modules(rel))
}

pub fn in_node_modules(file: &Path) -> bool {
    file.components().any(|c| c.as_os_str() == "node_modules")
}

pub fn is_relative_specifier(spec: &str) -> bool {
    matches!(spec, "." | "..") || spec.starts_with("./") || spec.starts_with("../")
}

/// Relative import string between two files. Always prefixed with `./` when
/// not climbing with `../`, since bare paths would parse as bare-package
/// specifiers.
pub fn get_import_path(from_file: &Path, to_file: &Path) -> String {
    let from_dir = from_file.parent().unwrap_or(Path::new(""));
    let rel = pathdiff::diff_paths(to_file, from_dir).unwrap_or_else(|| to_file.to_path_buf());
    let normalized = extensionless(&rel);
    if normalized.starts_with("../") {
        normalized
    } else {
        format!("./{normalized}")
    }
}
