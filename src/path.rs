use std::path::Path;

pub fn barrel_export_path(file: &Path, barrel_dir: &Path, alias: Option<&str>) -> String {
    let rel = file.strip_prefix(barrel_dir).unwrap_or(file);
    let without_ext = rel.with_extension("");
    let prefix = alias.unwrap_or(".");
    format!("{prefix}/{}", without_ext.display())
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
    let without_ext = rel.with_extension("");
    let normalized = without_ext.to_string_lossy().into_owned();
    if normalized.starts_with("../") {
        normalized
    } else {
        format!("./{normalized}")
    }
}
