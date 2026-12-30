use std::path::{Path, PathBuf};

use oxc_resolver::{ResolveError, ResolveOptions, Resolver, TsconfigDiscovery};

pub struct ModuleResolver {
    inner: Resolver,
}

impl ModuleResolver {
    pub fn new() -> Self {
        let options = ResolveOptions {
            // `.d.ts` comes last so that `index.js` wins over its own typings.
            extensions: strings(&[
                ".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs", ".d.ts",
            ]),
            // NodeNext projects import `./a.ts` as `./a.js`.
            extension_alias: vec![
                (".js".into(), strings(&[".ts", ".tsx", ".js", ".d.ts"])),
                (".jsx".into(), strings(&[".tsx", ".jsx"])),
                (".mjs".into(), strings(&[".mts", ".mjs", ".d.mts"])),
                (".cjs".into(), strings(&[".cts", ".cjs", ".d.cts"])),
            ],
            // For `exports` in package.json, which workspace packages often use.
            condition_names: strings(&["typescript", "types", "import", "require", "node"]),
            // Auto walks up from each resolved file to find the nearest
            // tsconfig. Required for monorepos where `paths` differ per package.
            tsconfig: Some(TsconfigDiscovery::Auto),
            ..ResolveOptions::default()
        };
        Self {
            inner: Resolver::new(options),
        }
    }

    /// Must use `resolve_file` (not the dir-form API): `TsconfigDiscovery::Auto`
    /// is silently ignored by the dir form.
    pub fn try_resolve(&self, specifier: &str, from_file: &Path) -> Result<PathBuf, ResolveError> {
        self.inner
            .resolve_file(from_file, specifier)
            .map(|res| res.full_path())
    }

    pub fn resolve(&self, specifier: &str, from_file: &Path) -> Option<PathBuf> {
        self.try_resolve(specifier, from_file).ok()
    }
}

impl Default for ModuleResolver {
    fn default() -> Self {
        Self::new()
    }
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}
