# Antigravity Agent Rules

## Naming Conventions

- **Functions & Facade Methods**: Always use `camelCase` (e.g. `Json::lastErrorMsg()`, `Str::startsWith()`, `File::isDirectory()`).
  - Do **not** add `snake_case` aliases on RHP facades.
  - Legacy PHP `snake_case` function names (e.g. `json_last_error_msg()`, `array_chunk()`) should only be supported as legacy PHP sugar syntax via `LEGACY_PHP_FUNCTION_MAPPINGS` (`src/lexer/facade.rs`), IR lowering (`src/ir/lower.rs`), or `dispatch_php_fun` (`src/vm/facade.rs`), and migrated to canonical `camelCase` facade methods by `rhp migrate`.
- **Variables**: Always use `snake_case` (e.g. `last_error`, `decode_options`, `user_id`).

---

## Workspace Modularization (Gradual Phase 4 Guide)

RHP uses a **single monorepo** (like `oven-sh/bun`) with a Cargo `[workspace]`. Individual crates live inside this repository under `crates/` (or `src/<crate>/`) and are linked via local `path` dependencies — **do not** create separate Git repositories for internal crates.

### Dependency Layering (Extract Bottom-Up)
Extract leaf modules first so lower tiers never depend on higher tiers:
1. **Tier 0 (`rhp-collections`)**: `src/collections.rs` (`FxHashMap`, `FxIndexMap`, `ObjectPool`) — depends only on `rustc-hash` and `indexmap`.
2. **Tier 1 (`rhp-lexer`, `rhp-ast`)**: `src/lexer/`, `src/ast/` — token spans, AST nodes, visitors.
3. **Tier 2 (`rhp-parser`, `rhp-diagnostic`, `rhp-type-system`)**: `src/parser/`, `src/diagnostic/`, `src/type_system/`.
4. **Tier 3 (`rhp-ir`, `rhp-jit`)**: `src/ir/`, `src/jit/`.
5. **Tier 4 (`rhp-vm`, `rhp-runtime`)**: `src/vm/`, `src/runtime/`.

### Rules for Extracting One Crate at a Time
1. **Convert root `Cargo.toml` to a workspace** (on the first extraction):
   - Keep `[package] name = "rhp"` as the root crate, add `[workspace] members = [".", "crates/rhp-collections", ...]` and `[workspace.lints]` so every crate inherits the same `rust` / `clippy` guardrails (`[lints] workspace = true`).
2. **Preserve backwards compatibility via re-exports**:
   - In `src/lib.rs`, replace `pub mod collections;` with `pub use rhp_collections as collections;` so all existing `rhp::collections::*` paths and integration tests keep working unchanged.
3. **No circular dependencies**:
   - If two modules depend on each other, extract the shared types into a lower-tier crate first rather than merging them.
4. **Verify after every extraction**:
   - Run `cargo check --workspace --tests` and `cargo test -p <new-crate>` before moving to the next crate.

