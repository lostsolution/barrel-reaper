# CLAUDE.md

Rust port of `barrel-reaper`: a library (`reap` in `src/lib.rs`) with a thin CLI on top (`src/cli/`, behind the default `cli` feature).

Read `ARCHITECTURE.md` before changing the pipeline. It records why the design is the way it is.

## Before claiming done

CI denies warnings and checks formatting: run `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test`.

For changes on the hot path (walk, pre-filter, resolve, rewrite), compare the opt-in benchmark before and after:
`cargo test --release --test stress -- --ignored --nocapture`.

## Hard constraints

- **Byte-equal output is the contract.** Every `*.expected` file under `tests/fixtures/` is the oracle for its scenario. Any change that alters those files must be deliberate and discussed.
- **Do not reintroduce TypeScript.** The TS implementation was intentionally deleted; git history is the reference.
- **`tsconfig.json` files under `tests/fixtures/` are fixture data**, not project config. Each scenario owns the one(s) it needs.

## Conventions

- KISS / DRY only after duplication appears. No premature abstractions, no traits or generics until a second concrete need exists.
- Free functions over structs unless state outlives a single call (`ModuleResolver`'s resolver cache and `ExportCollector`'s traversal accumulators both qualify).
- The public surface stays minimal: `reap` and the types it takes and returns. The per-module types under `exports::`/`imports::`/`resolver::` are public only for tests.
