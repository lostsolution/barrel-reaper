# Architecture

## Pipeline

`reap(ctx)` runs `collect_exports` upfront, then streams each consumer file
through a single parallel pipeline that reads once, rewrites in place, and
writes back:

```
                ┌──────────────────┐
                │ ModuleResolver   │  oxc_resolver in Auto mode —
                │ (tsconfig-aware) │  per-file tsconfig discovery
                └────────┬─────────┘
                         │
   ┌─────────────────────┼──────────────────────────────────┐
   ▼                     ▼                                  ▼
┌──────────────┐  ┌────────────────────────────────────────────┐
│ exports.rs   │  │ imports::walk_barrel_candidates            │
│              │  │  (walker → par_bridge → per-file worker)   │
│ Walk barrel  │  │   ┌──────────┐ ┌──────────┐ ┌──────────┐   │
│ recursively, │  │   │ read once│→│ parse +  │→│ reaper:: │   │
│ build symbol │  │   │ + filter │ │ extract  │ │ rewrite  │   │
│ → source map │  │   │ needles  │ │ stmts    │ │ + write  │   │
│              │  │   └──────────┘ └──────────┘ └──────────┘   │
└──────┬───────┘  └────────────────────────┬───────────────────┘
       └──────────── exports ──────────────┘
                            ▼
                     Vec<ReapedFile>
```

The consumer pipeline is one pass: each worker reads the
source once and reuses it for both parse and rewrite — no second read. The
walker itself stays sequential and feeds rayon via `par_bridge`, so CPU work
starts as soon as the first matching entry is yielded.

`find_barrel_imports` (public, used by tests) is a thin wrapper around the
same `walk_barrel_candidates` helper with a discovery-only closure; it doesn't
run the rewriter.

## Module responsibilities

| Module       | Owns                                                      |
| ------------ | --------------------------------------------------------- |
| `lib.rs`     | Public surface: `reap`, `Context`, `ReapedFile`, `ReapError`, `SymbolKind` |
| `resolver.rs`| `ModuleResolver` — wraps `oxc_resolver` with `TsconfigDiscovery::Auto` (per-file walk-up) |
| `exports.rs` | `collect_exports` — recursive walk of the barrel; produces `HashMap<String, BarrelExport>` keyed by published name |
| `imports.rs` | `walk_barrel_candidates` — shared discovery pipeline. `find_barrel_imports` — public discovery-only wrapper |
| `reaper.rs`  | `rewrite` — formats new imports from `(source, statements)`, splices them in by byte span |
| `path.rs`    | Path and file-type helpers. No `Context` coupling |
| `cli/`       | `Args` and the headless runner: calls `reap`, prints warnings and the summary to stderr. Behind the `cli` feature |

## Key design decisions

**In-place replacement by byte span.** Each barrel import is replaced exactly
where it stands, using its `oxc_span::Span`, in a single `&str` walk. Nothing
else in the file moves, so shebangs, `'use client'`, header comments and code
on the same line survive.

**Never delete what we can't rewrite.** When only some names of an import can
be rewritten, the rest stay in a narrowed import from the barrel. Namespace
imports (`import * as Lib`) and consumer re-exports (`export { Foo } from`) are
left alone and reported in `ReapedFile::skipped`.

**Two levels of errors.** Bad input that would affect every file (barrel, root,
glob) is a `ReapError` and stops the run before any write. A problem with one
consumer (syntax error, failed write) is recorded on its `ReapedFile`, and the
other files still go through. Results are sorted by path, so output is stable.

`debug: true` is the one case where library code prints: resolver outcomes for
files that mention the barrel but don't import it go straight to stderr.

**Structs only when state outlives a single call.** Short-lived accumulators
pass by `&mut` on the stack — no struct needed. Two cases earn the struct:
`ModuleResolver` caches `oxc_resolver` state across the whole run, and
`ExportCollector` bundles one barrel walk's cross-call state (`visited`,
`exports`, plus immutable borrows of `barrel` / `barrel_dir` / `alias` /
`resolver`) so the recursive methods don't have to thread the same six
parameters through every call. The public `collect_exports` constructs one,
runs `&mut self` methods, and moves the populated `HashMap` out.

**Plain path equality.** The barrel path and the search root are canonicalized
once. `oxc_resolver` returns absolute, symlink-free paths when given an
absolute importer, so comparing paths needs no extra syscall per import.

**Fast-string pre-filter.** Before parsing, each candidate file is scanned
for short needles built from the barrel alias and the names of its file, its
directory and its package's directory.
Files without a likely barrel import are skipped. In a synthetic 10k-file
tree (2k importers + 8k noise), the noise files never reach the parser. Files
below the barrel's directory skip the filter, because they can import the
barrel as `.` or `../index`.

**Per-file tsconfig discovery, delegated.** `ModuleResolver` is configured
with `TsconfigDiscovery::Auto`, which makes `oxc_resolver` walk up from each
*resolved file* to find the nearest `tsconfig.json` and apply its `paths` /
`baseUrl` / `extends` / `references`. This means monorepos with multiple
tsconfigs (different `paths` per package, `extends` chains, project
references) work without us having to manage a resolver cache by hand. The
constraint: this only works through `Resolver::resolve_file(file, spec)`,
not `Resolver::resolve(dir, spec)` — the dir-form API silently ignores
`Auto` mode.

## Export lookup

Exports are keyed by published name. The import side looks up each requested
name and inherits its `SymbolKind`, so the default-vs-named *output* shape is
decided at lookup time. The import-side AST shape (`default as def` is
technically `Named` in the AST) is intentionally not load-bearing.

`BarrelExport` also keeps the name the source module uses, so
`export { a as b } from './m'` becomes `import { a as b } from './m'`. The first
writer of a name wins and each file's explicit exports are visited before its
`export *`, because ESM lets explicit exports shadow star exports.

**Which path a consumer gets:**

- Target inside the barrel directory: a consumer-relative path, or an alias path
  when there is an alias. An alias path must resolve to the target from the
  consumer. If it doesn't (a package whose `exports` only lists its entry
  point), a consumer that imported the barrel by a relative path gets a relative
  path. For the others the barrel import is kept and the name is flagged.
- Relative re-export to a file outside it: a consumer-relative path.
- Non-relative re-export (`react`, `~/utils`): the barrel's own specifier, if
  it is a package or resolves to the same file from the consumer. Otherwise a
  consumer-relative path, because `paths` can differ per package.
- Names found below `export * from 'pkg'` are imported from `pkg`, never from
  its inner files.
- Relative re-export that doesn't resolve: no path is correct, so the name is
  flagged as unresolved.

Paths are written without an extension unless the consumer spelled one out
(`../lib/index.js`), as NodeNext requires. A NodeNext consumer that imports the
barrel through a bare alias gives no such hint and gets extensionless paths.

## Concurrency

The walker runs sequentially and feeds one `par_bridge` pipeline. Each worker
does all the work for its file: read, pre-filter, parse, resolve, rewrite,
write. Directory traversal isn't worth parallelizing for the file counts this
tool sees.

`ModuleResolver` and the exports `HashMap` are shared by `&` across threads;
both are `Send + Sync`. `oxc_allocator::Allocator` is `!Send` but is constructed
fresh inside each closure, so the constraint never escapes a single thread.

## Validation

`tests/reaper.rs` exercises the public API against `tests/fixtures/`. Each
scenario directory holds a barrel + one or more consumers, with sibling
`consumer.expected` files asserting byte-for-byte equality after rewrite:

- `full-suite/` — complex barrel exercised both via-alias and via-relative
- `chained/` — multi-level wildcard re-export chain
- `nested-reexports/` — named, namespace, specifier-only and out-of-barrel
  re-exports, some reached through a nested `export *`; via alias and relative
- `mixed/` — default + named + renamed + type imports in one consumer
- `monorepo/` — two packages, two tsconfigs; the alias `@core` is *only*
  defined in the consumer's tsconfig. This is the one that proves per-file
  tsconfig discovery is working — locking to a single barrel-side tsconfig
  (the previous behavior) would silently miss every consumer here.
- `unresolved/` — consumers import names the barrel doesn't export. Two
  shapes: `consumer/` (every name unresolved → statement left intact, names
  flagged) and `consumer-partial/` (one name resolves → direct import emitted,
  the other stays in a narrowed barrel import and is flagged). Asserts
  `ReapedFile::unresolved` carries the missing names so the CLI can surface
  them as `warning:` lines on stderr.
- `unresolvable-source/` — barrel re-exports `X` from a path that doesn't
  resolve on disk. In relative mode we have no absolute target, so we can't
  compute the consumer-relative path; the name is flagged rather than
  rewritten against a wrong path.

`tests/scenarios.rs` holds small single-purpose cases that build their own temp
project. `tests/typecheck.rs` (opt-in, needs `npx`) runs `tsc` on the
`.expected` files, since byte-equality can't tell whether they are valid
TypeScript.

Any output drift on any `.expected` file fails CI.
