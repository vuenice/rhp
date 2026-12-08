# Antigravity Agent Rules

## Naming Conventions

- **Functions & Facade Methods**: Always use `camelCase` (e.g. `Json::lastErrorMsg()`, `Str::startsWith()`, `File::isDirectory()`).
  - Do **not** add `snake_case` aliases on RHP facades.
  - Legacy PHP `snake_case` function names (e.g. `json_last_error_msg()`, `array_chunk()`) should only be supported as legacy PHP sugar syntax via `LEGACY_PHP_FUNCTION_MAPPINGS` (`src/lexer/facade.rs`), IR lowering (`src/ir/lower.rs`), or `dispatch_php_fun` (`src/vm/facade.rs`), and migrated to canonical `camelCase` facade methods by `rhp migrate`.
- **Variables**: Always use `snake_case` (e.g. `last_error`, `decode_options`, `user_id`).
