use std::io::{IsTerminal, Write};
use std::time::Instant;

use anyhow::{Result, bail};

use crate::{Context, reap};

use super::Args;

pub fn run(args: &Args) -> Result<()> {
    let barrel_file = if args.barrel_file.is_absolute() {
        args.barrel_file.clone()
    } else {
        args.root_dir.join(&args.barrel_file)
    };

    let ctx = Context {
        barrel_file,
        barrel_alias: args.barrel_alias.clone(),
        search_glob: args.search_glob.clone(),
        root_dir: args.root_dir.clone(),
        dry_run: args.dry_run,
        debug: args.debug,
    };

    let started = Instant::now();
    let results = reap(&ctx)?;
    let elapsed = started.elapsed();

    let stderr_tty = std::io::stderr().is_terminal();
    let mut stderr = std::io::stderr().lock();

    if args.verbose {
        for r in &results {
            if r.imports_rewritten == 0 || r.write_error.is_some() {
                continue;
            }
            let display = r
                .file_path
                .strip_prefix(&ctx.root_dir)
                .unwrap_or(&r.file_path);
            writeln!(stderr, "reaped: {}", display.display())?;
        }
    }

    let mut warnings = 0usize;
    let mut write_failures = 0usize;
    for r in &results {
        let display = r
            .file_path
            .strip_prefix(&ctx.root_dir)
            .unwrap_or(&r.file_path)
            .display();
        if let Some(err) = &r.write_error {
            writeln!(stderr, "error: {display}: could not write: {err}")?;
            write_failures += 1;
        }
        if r.syntax_error {
            writeln!(
                stderr,
                "warning: {display}: skipped, the file has syntax errors"
            )?;
            warnings += 1;
        }
        for name in &r.unresolved {
            writeln!(
                stderr,
                "warning: {display}: could not rewrite '{name}' (not exported by the barrel, not importable from here, or defined in this file)",
            )?;
        }
        for usage in &r.skipped {
            writeln!(
                stderr,
                "warning: {display}: `{usage}` still uses the barrel (not supported)",
            )?;
        }
        warnings += r.unresolved.len() + r.skipped.len();
    }

    let reaped = || {
        results
            .iter()
            .filter(|r| r.imports_rewritten > 0 && r.write_error.is_none())
    };
    let reaped_files = reaped().count();
    let total_imports: usize = reaped().map(|r| r.imports_rewritten).sum();
    let verb = if ctx.dry_run { "would reap" } else { "reaped" };
    let warn_suffix = if warnings > 0 {
        format!(
            " · {warnings} warning{}",
            if warnings == 1 { "" } else { "s" }
        )
    } else {
        String::new()
    };
    let summary = format!(
        "{verb} {reaped_files} file{} · {total_imports} import{} rewritten{warn_suffix} · {:.2?}",
        if reaped_files == 1 { "" } else { "s" },
        if total_imports == 1 { "" } else { "s" },
        elapsed,
    );

    if stderr_tty {
        writeln!(stderr, "\x1b[1m{summary}\x1b[0m")?;
    } else {
        writeln!(stderr, "{summary}")?;
    }

    if write_failures > 0 {
        bail!("{write_failures} file(s) could not be written");
    }
    Ok(())
}
