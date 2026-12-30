---
title: "Comparison"
description: "How RHP compares to PHP, Rust, JavaScript, Python, Go, Dart, TypeScript, and Zero."
section: "Getting Started"
order: 2
---

> **Note:** If you want to see benchmark comparisons, please check out [RHP Benchmarks](https://github.com/vuenice/rhp-examples/blob/main/benchmarks/README.md).

---

## RHP vs PHP

### Does RHP support PHP-like Object-Oriented Programming (OOP)?

Yes. RHP supports full object-oriented programming just like PHP—including classes, traits, inheritance, `interface`, `abstract`, `final`, and `readonly`—while adding `enum`, `struct`, and `shared class` for safely sharing boot-time state across workers.

```rhp
interface CacheStore {
    public function get(string $key): ?string;
}

readonly class AppConfig {
    public function __construct(public string $env) {}
}
```

### Does RHP come with a multi-core, multi-process, and multi-thread runtime like Swoole?

Yes. RHP ships a multi-core, multi-process, and multi-thread runtime right inside the same binary—just like Swoole, without needing external PHP extensions or a separate web server. It uses a master supervisor, pre-forked workers, and a multi-threaded Tokio async runtime to utilize all available CPU cores.

On top of that, RHP is memory-safe by design with `shared class`: long-lived resources like database connection pools or read-only caches are created once at boot and safely shared across all worker threads, while regular request variables remain strictly isolated per request and are cleaned up automatically so one request can never leak state into another.

```rhp
shared class DatabasePool {
    public readonly string $dsn;

    public function __construct(string $dsn) {
        $this->dsn = $dsn;
    }

    public function queryUser(int $id): array {
        return DB::table('users')->where('id', $id)->first();
    }
}
```

### Does RHP support `echo` and `ob_*` methods for templating like PHP?

No. RHP includes **Rade**, a dedicated, high-performance templating engine built directly into the same binary (inspired by Laravel Blade). Instead of mixing `echo` and output buffering (`ob_start` / `ob_get_clean`) with HTML, templates live in `.rade.rhp` (or `.rade`) files and compile to optimized RHP code with automatic escaping and caching.

```html
<!-- resources/views/welcome.rade.rhp -->
<div class="user-card">
    <h1>Welcome, {{ $user['name'] }}!</h1>

    @if ($user['is_admin'])
        <span class="badge">Administrator</span>
    @else
        <span>Member</span>
    @endif
</div>
```

```rhp
return View::render('welcome', ['user' => $user]);
```

### Does RHP back-support legacy PHP functions and function naming style?

Yes, RHP supports legacy PHP functions for backward compatibility via `phpFun::`, but developers and AI agents are strongly discouraged from using them in new code.

For new code, RHP enforces clean naming conventions (`camelCase` for functions and methods, `snake_case` for variables, `PascalCase` for classes) and lets you call most native operations directly as member methods on values:

```rhp
$name: string = "  Hello RHP  ";
$clean: string = $name->trim()->lowerCase();
```

---

## RHP vs Rust

### Does RHP take time for compilation and disk space like Rust?

**No — normal `.rhp` apps do not have this problem.**

* **No `cargo` / `rustc` in the `.rhp` pipeline:** `rhp` never transpiles `.rhp` to Rust and never invokes `cargo` or `rustc` at runtime or build time.
* **In-memory compilation & execution:** Both `rhp run dev` and `rhp run build` compile `.rhp` source in memory and execute it on RHP's VM:
  * `rhp run dev` disables JIT and reloads changed files in memory when `mtime` updates—no binary is written to disk.
  * `rhp run build` enables the in-memory Cranelift JIT (`opt_level: 2`)—still without writing an output binary or `target/` directory.
* **Precompiled runtime:** The Tokio/HTTP runtime and built-in facades are already compiled into the `rhp` binary.
* **Minimal disk writes:** The only compilation-related disk writes for normal `.rhp` apps are small compiled `.rhp` view files in the Rade view cache.

**Where it *does* still apply:**
1. **Building `rhp` itself** from source (`cargo build` / `target/`).
2. **Building Tier 2 native Rust plugins** (`cdylib` crates scaffolded with a `Cargo.toml`)—which only affects plugin authors compiling Rust crates, not `.rhp` app users (direct `.rs` imports are disallowed).

### Does RHP support Rust-like scalar data types?

Yes, via `#` contracts. You or an AI agent don't have to write sized scalar types (`u8`, `u16`, `i32`, `f64`, etc.) up front—you can add them later during optimization or refactoring. Beginners don't need to learn them right away because they live on separate contract lines above the statement rather than cluttering the code itself:

```rhp
#param $port: u16
#returns u16
function normalizePort($port: int): int {
    #var $offset: u8
    $offset: int = 1;
    return $port + $offset;
}
```

### Does RHP require defining error types in variables like Rust?

No. You don't have to wrap return values in `Result<T, E>` variables. Instead, you can declare `#throws` contracts above a function definition so the compiler and tooling know exactly which exceptions a function can throw:

```rhp
#throws ValidationException
#throws IoException
function saveProfile($data: array): void {
    if (!$data->has('email')) {
        throw new ValidationException('Email is required');
    }
}
```

---

## RHP vs JavaScript

### Does RHP support statements without semicolons like JS?

Yes. You can omit semicolons while writing code, and the mandatory linter (`rhp run lint`) will automatically insert them in place.

---

## RHP vs Python

### Does RHP support mandatory indentation like Python?

Yes, for code readability—except you don't have to format it manually. The mandatory linter automatically applies consistent indentation for clean code reviews, while the compiler itself reads your code regardless of indentation.

### Does RHP work without curly braces?

Yes. If your code is already properly indented, the RHP linter will automatically insert curly braces `{ ... }` for you—so Python developers don't have to do extra work.

---

## RHP vs Go

### Does RHP support Go-like error handling?

Yes. Prepending `@` to an expression evaluates it safely and returns a Go-like `[$resp, $fail]` tuple, where `$fail` holds the thrown exception object (or `null` on success). RHP also supports traditional `try`/`catch`, though developers and AI agents are encouraged to use `@`.

This cuts down on `try`/`catch` nesting and eliminates PHP's old `@` error-suppression pitfall:

```rhp
function fetchUser($id: int): array {
    if ($id <= 0) {
        throw new InvalidArgumentException('Invalid user ID');
    }
    return ['id' => $id, 'name' => 'Ada'];
}

[$user, $err] = @fetchUser(0);
if ($err !== null) {
    Log::error($err->getMessage());
    return;
}
```

---

## RHP vs Dart

### Does RHP support Dart-like synchronous and asynchronous execution?

Yes. RHP defaults to Dart-like synchronous execution so migrated PHP code behaves identically. Standard facades (`DB`, `File`, and `Http`) run blocking synchronous operations—which is what most backend handlers need—while `Future`, `ADB`, `AFile`, and `AHttp` give you non-blocking async execution whenever you want concurrency:

```rhp
// Synchronous (default)
$user = DB::table('users')->where('id', 1)->first();

// Asynchronous parallel execution
[$users, $profile] = Future::all([
    ADB::table('users')->get(),
    AHttp::get('https://api.example.com/profile'),
]);
```

---

## RHP vs TypeScript

### Does RHP support strict type checking like TypeScript?

Yes, without forcing you to annotate everything obvious. The mandatory linter infers obvious types from your code. Declaring base types on variable declarations and function parameters is mandatory, while complex nested types don't have to be written inline—you or an AI agent can add them later on separate `#` contract lines for clarity:

```rhp
#param $items: list<map<string, int>>
#returns list<string>
function extractKeys($items: array): array {
    $keys: list = [];
    foreach ($items as $item) {
        $keys[] = $item['name'];
    }
    return $keys;
}
```

---

## RHP vs Zero (AI-Friendly Tooling)

### Does RHP give errors in JSON or JSONL format like Zero?

Yes. `rhp check --json` (or `--format=json`) emits **NDJSON / JSONL** (one JSON object per line) with diagnostic codes, exact spans, and machine-applicable fixes. It also supports `--format=json-short`, a minimized JSONL stream designed to save AI agent token budgets, plus `--fix` to auto-apply safe edits.

### Can AI agents learn RHP without reading huge documentation?

Yes. Running `rhp spec --agent` outputs a compact, canonical language specification (~2–4k tokens, in Markdown or `--format=json`) covering grammar, types, built-in facades, and error ranges. You can also generate or update a slim `AGENTS.md` in your project root with `rhp spec --write-agents`.

### Can AI agents inspect codebases, explain errors, and run tests in JSON?

Yes. RHP is built with an agent-first CLI workflow:
* `rhp inspect --json` maps all functions, classes, structs, enums, interfaces, contracts, and tests in a file or directory as structured JSON.
* `rhp explain <CODE>` (e.g., `rhp explain RHP0201`) gives a clear explanation and fix for any diagnostic code.
* `rhp test --json` runs colocated `test "name" { ... }` blocks and outputs structured JSON results.
