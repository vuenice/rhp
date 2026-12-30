//! Canonical compact grammar, type system, ownership, and async rules for `rhp spec --agent`.

pub const GRAMMAR_SECTION: &str = r#"## 1. Grammar & Syntax
- Entry: `<?php` or `<?rhp`; `namespace Foo\Bar;`; static `use Foo\Bar;` / `use Str;`. No dynamic `include`/`require`/`eval`.
- Variables & Constants: `$name = expr;`, typed local `Type $name = expr;`, `const NAME = val;`. No variable variables (`$$x`).
- Literals: `int` (`42`, `0xFF`), `float` (`3.14`), `string` (`'plain'` with escapes, `"interp {$x}"`, `` `raw` ``), `bool` (`true`/`false`), `null`, arrays `[1, 2]` / `['k' => $v]`.
- Operators: arithmetic `+ - * / % **`, string concat `+`, member access `.`, null-safe `?.`, comparison `=== !== == != < <= > >= <=>`, null-coalesce `??`, pipe/union in types `|`.
- Control flow: `if`/`elseif`/`else`, `while`, `do..while`, `for`, `foreach ($xs as $k => $v)`, `switch`, `match ($x) { 1 => 'a', default => 'b' }`, `return`, `break`, `continue`.
- Functions & Closures:
  - `fun foo($a: int, $b: string = 'x') -> string { ... }`
  - Void functions MUST omit return type: `fun ping() { ... }` (`-> void` is rejected, `RHP0233`).
  - Named arguments use string key + `=>`: `connect('host' => 'localhost', 'port' => 8080)` (`RHP0206`). Required params precede optional (`RHP0230`).
  - Closures (auto-capture outer lexical variables): `fn($x: int) -> int => $x * 2`, `fn $x => $x * 2`, or `fn($x: int) -> int { return $x * $y; }`.
- OOP: `class` (`final`, `abstract`, `readonly`, `shared`), `interface`, `trait`, `enum`. Visibility: `public`, `protected`, `private`. Attributes: `#[Attr]`.
"#;

pub const TYPES_AND_MODEL_SECTION: &str = r#"## 2. Type System, Ownership & Async Model
- Primitive & Compound Types: `int` (i64), `float` (f64/Decimal), `string` (UTF-8), `bytes`, `rune` (Unicode scalar), `bool`, `null`, `never`, `mixed`, `object`, `array`, `list`, `dict`, `set`, `hashMap`, `iterable`, `callable`.
- Composite Types: nullable `T?` / `?T`, union `T|U`, tuple `[int, string]`.
- Mandatory Boundaries:
  - Explicit parameter and return types are required on boundary functions/methods (`RHP0201`, `RHP0202`), except void functions omit return type (`RHP0233`).
  - Typed properties require `Type $prop`. Variables assigned from `dict` or dynamic collections require explicit type annotation (`RHP0229`).
  - `dict` must be indexed via `$d['key']` or `$d.get('key')`, never `$d.key` (`RHP0228`).
- Ownership & References:
  - Pass-by-reference (`&$x`) and closure ref capture (`use (&$x)`) are forbidden (`RHP0220`, `RHP0224`).
  - Cyclic `$this` capture in property closures or bidirectional object links must use `Weak::to($this)` (`RHP0225`, `RHP0226`).
- `shared class` Rules:
  - All instance properties must be `readonly`; static properties must be `readonly` or concurrency primitives.
  - Constructors cannot capture request-scoped services (`Request`, `Response`, `Session`, `Cookie`).
  - Cannot be instantiated directly with `new` (managed/DI); non-shared classes cannot extend a `shared class`.
- Async & Concurrency:
  - `Future::*` (`value`, `error`, `all`, `any`, `timeout`, `delay`, `run`, `defer`), `Task::dispatch`/`blocking`, `Fiber::*`, `Semaphore::*`.
  - Non-blocking I/O facades: `AFile::*`, `AHTTP::*`, `ADB::*`.
- Unsupported PHP Features:
  - No `ReflectionClass`/`ReflectionMethod` (only minimal `Reflect::classExists`/`functionExists`), no `ob_start()` output buffering, no `curl_*` (use `HTTP::*`/`AHTTP::*`), no dynamic `include`/`require`/`eval`, no `&` references.
"#;
