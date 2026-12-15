# Language Specification & Architecture Document

## Table of Contents
- [Executive Summary & Design Decisions](#executive-summary--design-decisions)
  - [1. Type System Strategy: Medium (Gradual / Surface-Level Contracts)](#1-type-system-strategy-medium-gradual--surface-level-contracts)
  - [2. Type System & Numeric Datatypes](#2-type-system--numeric-datatypes)
- [Technical Architecture (Performance-First Paradigm)](#technical-architecture-performance-first-paradigm)
  - [Process & Threading Architecture](#process--threading-architecture)
  - [1. Compiler Pipeline & Execution Engine](#1-compiler-pipeline--execution-engine)
  - [2. Standard Library & Explicit Subtype System](#2-standard-library--explicit-subtype-system)
  - [Facade Library Pattern](#facade-library-pattern)
  - [Facade Tiering Architecture](#facade-tiering-architecture)
  - [Module System, Static Imports & Elimination of Dynamic Includes](#module-system-static-imports--elimination-of-dynamic-includes)
  - [Facade Extensibility: Runtime Macro Registration vs. Class Inheritance](#facade-extensibility-runtime-macro-registration-vs-class-inheritance)
- [Facades & Utility Helpers](#facades--utility-helpers)
  - [1. Arr Facade](#1-arr-facade)
  - [2. Str Facade](#2-str-facade)
  - [3. HTTP Facade](#3-http-facade)
  - [4. File Facade](#4-file-facade)
  - [5. Session Facade](#5-session-facade)
  - [6. Image Facade](#6-image-facade)
  - [7. URL Facade](#7-url-facade)
  - [8. Trace & Telemetry Facades (OpenTelemetry Observability)](#8-trace--telemetry-facades-opentelemetry-observability)
- [Asynchronous Non-Blocking Concurrent Core](#asynchronous-non-blocking-concurrent-core)
- [Process Model & Database Pooling](#process-model--database-pooling)
- [Dual-Engine Execution Modes (Development vs Production Mode)](#dual-engine-execution-modes-development-vs-production-mode)
  - [Overview & Execution Modes Strategy](#overview--execution-modes-strategy)
  - [Developer Experience Framework (`rhp run dev`)](#developer-experience-framework-rhp-run-dev)
  - [Implementation Code Sketch](#implementation-code-sketch)
  - [Execution Matrix](#execution-matrix)
- [Technical Language Construction Architecture (20 Technical Points)](#technical-language-construction-architecture-20-technical-points)

---

## Executive Summary & Design Decisions

### 1. Type System Strategy: Medium (Gradual / Surface-Level Contracts)

- **Function & Method Boundaries:** Enforces strict parameter and return types across signatures to guarantee API predictability, IDE intelligence, and compile-time boundary safety.
- **Function Bodies:** Evaluated using dynamic inference and assignment, preserving rapid prototyping, clean syntax, and low syntactic overhead.
- **Reference Mechanics:** Explicit pass-by-reference (`&$var`) is removed in favor of explicit returns and mutable collection wrappers. Objects pass by reference handle, while arrays/strings utilize Copy-On-Write (COW) semantics.
- **Strict Type Safety & No Implicit Type-Shifting:** RHP enforces strict type boundaries akin to Rust. Once a variable holds a specific declared type (e.g. `int $x = 0;`), you cannot implicitly reassign it to an incompatible type (`$x = 'hello';` throws a Rust-style `VariableTypeMismatch` compile/runtime error).
- **Parameter Ordering (Required Before Optional):** In all function definitions, class/trait/interface/enum methods, closures, and arrow functions, all required parameters (parameters without default values) must strictly precede optional parameters (parameters with default values). The RHP linter (`rhp run lint`) automatically reorders definitions to enforce this invariant.
- **Named Arguments (`'name' => value`):** A call is entirely positional or entirely named. The label is a string literal matching the parameter's bare name (`'ssl' => true` binds `$ssl`). Named arguments may be in any order, and an omitted name keeps the default. PHP's `name: value` form is rejected. An empty argument slot is a parse error. A missing required name is a compile error.

### 2. Type System, Type Hints & Casting Syntax

| Feature | Syntax | Architectural Rationale |
| :--- | :--- | :--- |
| **Type Casting** | `int($x)`, `string($x)` | Functional type conversion syntax `int($x)`, `string($x)`, `float($x)`, `bool($x)`. C-style/PHP-style `(int)$x` is not supported. |
| **Scalar Type Hints** | `$x: int`, `$name: string`, `$rate: float`, `$flag: bool` | Strictly lowercase primitive keywords for function boundaries. Capitalized variants (e.g., `String`, `Integer`) are strictly rejected at parse and check time. |
| **Collection Type Hints** | `$arr: list`, `$arr: dict`, `$arr: set`, `$arr: hashmap` | Explicit high-performance collection subtypes backed by dedicated Rust heap structures (`Box<Vec<PhpValue>>`, `Box<IndexMap>`). Enforces strict type boundaries. |
| **Permissive Parent Type** | `$arr: array = [1, 2, 3];`<br/>`function myFunc(): array` | Permissive parent collection type for backward compatibility. Accepts all collection variants (`list`, `dict`, `set`, `hashmap`) interchangeably behind a memory-safe pointer. |

- **Dynamic Typing via PhpValue & Flexible Reassignment:** Untyped variables (or variables initialized with standard PHP array syntax) store values dynamically under the hood using a unified type enum (`PhpValue`). Developers can easily reassign an untyped or `array`-hinted variable from a sequential list structure to a dictionary or map structure without throwing a type error:
  ```php
  $arr = [1, 2, 3];
  $arr = ['name' => 'yogesh']; // Seamless flexible reassignment

  $arr: array = [1, 2, 3];
  $arr = ['name' => 'yogesh']; // Supported via permissive parent array type
  ```
- **Strict Type Bounds vs. Dynamic Variables:** While dynamic flexibility applies to untyped and generic `array`-hinted variables, once a variable or parameter is explicitly type-hinted with a strict collection subtype (like `$arr: list` or `$arr: dict`) or a primitive scalar (like `$x: int`), RHP enforces strict type boundaries and throws a Rust-style value/type error if assigned an incompatible type.
- **Variable & Parameter Declarations — Colon Syntax (`$x: int = 10;`, `function foo($x: string)`):**
  - Typed variable declarations require colon notation: `$x: int = 10;`, `$name: string = "Alice";`, `$rate: float = 0.05;`, `$flag: bool = true;`, or uninitialized `$x: int;`.
  - Prefix type declarations (`int $x = 10;` or `string $name;`) are **strictly unsupported** and produce an informative compile-time parse error:
    ```text
    ParseError: Prefix type syntax 'int $x' is not supported. Use colon type syntax '$x: int' instead (e.g., '$x: int = ...;').
    ```
  - This rule applies consistently to local variables (`$x: int?`), class properties (`public $id: int? = null;`), and formal function/method parameters (`function compute($val: int?)`). Nullable types use postfix `?` exclusively (e.g., `$id: int?`, `$name: string?`), matching Kotlin and Swift. Prefix nullable syntax (`?int`) is disallowed with a compile-time parse error directing to postfix notation.
- **Type Conversion — Functional Syntax Only (`int($x)`, `string($x)`):**
  - Type conversions must use functional syntax: `int($x)`, `string($x)`, `float($x)`, `bool($x)`.
  - C-style and PHP-style parenthesized casts (`(int)$x`, `(string)$x`, `(float)$x`, `(bool)$x`) are **strictly unsupported** and produce an informative compile-time parse error:
    ```text
    ParseError: Type cast syntax '(int)' is not supported in RHP. Use functional conversion 'int(...)' instead (e.g. 'int($x)').
    ```
- **Default Integers and Floats:** Default/standard integer and float types use `i32` (`Int` and `Float` wrappers/primitives).
- **Extended Rust Numeric Types & Fluent APIs:** Developers can also use all other native Rust numeric types in our language (such as `i64`, `f64`, `u32`, etc.). They can be constructed and manipulated fluently via type wrappers, e.g.:

```php
Int::i64()->random()->add()->subtract()

Float::i64()->toDecimal(2)
```

---

## Technical Architecture (Performance-First Paradigm)

### Process & Threading Architecture

```mermaid
flowchart TD
    subgraph Master["RHP SUPERVISOR (Master Process)"]
        direction TB
        M1["- Reads rhp.toml (port, workers, timeouts, watch rules)"]
        M2["- Single-threaded Boot Phase: loads index.rhp"]
        M3["- Builds static routing table, container, compiled bytecode/JIT"]
        M4["- Binds shared TCP listening socket"]
        M5["- File watcher & process supervisor (SIGCHLD / respawn)"]
    end

    Master -->|fork pre-forked pool| W1["WORKER PROCESS 1<br/>- Post-fork: Tokio & DB Pool<br/>- Request Loop: RequestArena O(1)"]
    Master -->|fork pre-forked pool| W2["WORKER PROCESS 2<br/>- Post-fork: Tokio & DB Pool<br/>- Request Loop: RequestArena O(1)"]
    Master -->|fork pre-forked pool| W3["WORKER PROCESS 3<br/>- Post-fork: Tokio & DB Pool<br/>- Request Loop: RequestArena O(1)"]
```

```text
┌────────────────────────────────────────────────────────────────────────┐
│                   RHP SUPERVISOR (Master Process)                      │
│ - Reads rhp.toml (port, worker count, timeouts, file watch rules)      │
│ - Executes index.rhp Boot Phase (Sync, strictly single-threaded)       │
│ - Freezes routing tables, container shared services, bytecode into CoW heap │
│ - Binds shared TCP listening socket (passed fd / SO_REUSEPORT)         │
│ - File watcher (hot reloading) & process supervisor (reaps & respawns) │
└───────────────────┬────────────────────────────────┬───────────────────┘
                    │ fork() (Pre-forked pool at boot)│ fork()
                    ▼                                ▼
       ┌────────────────────────┐       ┌────────────────────────┐
       │    WORKER PROCESS 1    │       │    WORKER PROCESS 2    │
       │                        │       │                        │
       │ Post-fork init:        │       │ Post-fork init:        │
       │ - Starts Tokio/Async   │       │ - Starts Tokio/Async   │
       │ - Inits DB Pool (sqlx) │       │ - Inits DB Pool (sqlx) │
       │                        │       │                        │
       │ Request Serving Loop:  │       │ Request Serving Loop:  │
       │ - RequestArena (O(1)   │       │ - RequestArena (O(1)   │
       │   bulk drop per req)   │       │   bulk drop per req)   │
       │ - Dispatches handlers  │       │ - Dispatches handlers  │
       └────────────────────────┘       └────────────────────────┘
```

#### Core Process Rules:
1. **Single Entrypoint (`index.rhp`) & Runtime Ownership:** The runtime owns the server; userland never writes a socket listen loop. Infrastructure settings (ports, worker count, memory limits) belong in `rhp.toml`.
2. **Pre-forked Worker Pool:** The master forks $N$ persistent workers at boot. Each worker handles many requests concurrently. Fault isolation is guaranteed: a panic, crash, or memory cap violation in one worker is caught by the supervisor via `SIGCHLD`, and a fresh worker is respawned immediately without service interruption.
3. **No Threads / No DB Connections in Boot Phase:** POSIX `fork()` copies only the calling thread. If the master process ran a multi-threaded Tokio runtime or held connection pool locks at fork time, child processes would deadlock. **Rule:** The master process remains strictly single-threaded during boot. Workers initialize their own Tokio runtime, thread pools, and database connection pools (`sqlx`, Redis) *after* fork.
4. **Boot Code Discipline:** Data created during boot is shared read-only across workers via OS Copy-on-Write (CoW). Attempting to call `DB::*` or spawn `Future::*` during boot triggers a fatal `BootPhaseViolation` error.
5. **Rolling Hot Reload:** In development mode (`rhp run dev`), the supervisor watches project files, re-executes boot, forks new workers, and sends `SIGQUIT` to drain and terminate older workers with zero downtime.

### 1. Compiler Pipeline & Execution Engine

- **Lexer:** Powered by `logos` for ultra-fast, deterministic finite automata (DFA) tokenization.
- **Parser:** Custom Pratt Parser combined with expression combinators to generate a typed Abstract Syntax Tree (AST).
- **Execution Model:** Lowers AST into a linear Intermediate Representation (IR) opcode stream executed by a register-based Bytecode VM written natively in Rust. Hot paths can be conditionally JIT-compiled via Cranelift.
- **Reference:** Take reference from [https://github.com/tagua-vm/tagua-vm](https://github.com/tagua-vm/tagua-vm)

### 2. Standard Library & Explicit Subtype System

Standard arrays are broken down into four underlying high-performance Rust types. To keep the parent array handle size small on the stack and avoid inline copy overhead, the inner array variants/representations utilize ref-counted interior mutability with Copy-On-Write (COW) semantics:

| Surface Type | Underlying Rust Representation | Primary Use Case |
| :--- | :--- | :--- |
| `Arr::list()` | `Rc<RefCell<Vec<PhpValue>>>` | Sequential indexed data, maximum CPU cache locality |
| `Arr::dict()` | `Rc<RefCell<IndexMap<String, PhpValue>>>` | Key-value map retaining strict insertion order |
| `Arr::set()` | `Rc<RefCell<HashSet<PhpValue>>>` | Unique collections with $O(1)$ membership and set algebra |
| `Arr::hashMap()` / `Arr::map()` | `Rc<RefCell<HashMap<PhpValue, PhpValue>>>` | Universal key-value map supporting complex keys |

### Facade Library Pattern

Global helper functions are eliminated in favor of object-oriented class facades (e.g., `Str::contains()`, `Arr::list()`, `Sys::env()`).

### Facade Tiering Architecture

- **Tier 1 (Built-in Native Facades):** Ship core facades (`Str`, `Arr`, `Future`, `Memory`, `Sys`, `DB`) pre-compiled inside the engine core.
- **Tier 2 (Custom Rust Plugins & Direct `.rs` File Imports):** Allows importing `.rs` files directly (`import "./Cache.rs";` or `use "./Cache.rs" as Cache;`), exposing high-performance helper classes (such as `Cache`, `Log`, `RateLimiter`, and custom extensions) without polluting the core language with non-core dependencies. These are compiled AOT via `rustc --crate-type cdylib` with SHA-256 caching or executed via the thread-safe in-process engine.
- **Tier 3 (Script-land Facades):** Allow standard facades written in your class static function for simple, non-performance-critical user utilities.

#### Direct Rust File Import (`import "./Cache.rs"`) for Helper Classes

To keep the core language syntax minimal and unbloated while providing extreme native performance at the framework and application level, RHP allows importing `.rs` files directly into `.rhp` scripts:

```php
// Direct import of Rust helper files
import "./Cache.rs";
import "./Log.rs" as Logger;
import FastCache from "./Cache.rs";
use "./Cache.rs";

// Static invocation without instantiation
Cache::set("session:token", "xyz123", 3600);
$token = Cache::get("session:token");
Cache::increment("views", 1);

Logger::info("Cache loaded successfully");
```

**Key Architectural Invariants:**
1. **Static Facade Guard:** Imported Rust files register as `Tier2RustPlugin` with `is_static_only: true`. Any attempt to instantiate (`new Cache()`) or extend (`class MyCache extends Cache`) is rejected at compile time.
2. **Compilation & Caching Pipeline:**
   - When `rustc` is available, the engine automatically compiles the `.rs` file into a native shared library (`cdylib` / `.so`) with SHA-256 caching in `target/tmp/rhp_cache/`.
   - Subsequent script boots link via `dlopen`/`dlsym` in microseconds.
3. **In-Process Fallback Engine:** For fast sub-millisecond cold starts in development (`rhp run dev`) or test environments, RHP includes an in-process thread-safe native engine (`RustCacheStore` & `RustLogStore`).
4. **FrozenValue State Boundaries:** Data shared across worker threads is stored using `FrozenValue`, ensuring strict thread safety across multi-threaded Tokio execution pools without garbage collection pauses or race conditions.

### Module System, Static Imports & Elimination of Dynamic Includes

Dynamic include and require constructs (`include`, `require`, `include_once`, `require_once`) are deliberately dropped from RHP, not ported.

#### Why Dynamic Include Does Not Fit

1. **Type Checking & Whole-Program Verification:**
   `require $path` pulls in arbitrary source files that the compiler cannot inspect during compilation. When paths are computed or evaluated dynamically at runtime, the compiler cannot know which classes, interfaces, traits, functions, or types will exist after the statement executes. That fundamentally undermines mandatory static types, symbol table resolution, devirtualization, and compile-time type checking.
2. **Standalone Binary Distribution (`rhp run build`):**
   A single compiled binary must know the complete program up front to build the closed-world dependency graph, perform dead-code elimination (tree-shaking), and link machine code. Runtime-loaded source files force an engine to bundle a compiler, parser, AST builder, or VM interpreter and dynamic file loader inside every production artifact.
3. **Scope Injection & Untyped Semantics:**
   In PHP, `include` executes code directly in the caller's active variable scope, leaking or overwriting local variables (`extract($data)`). Furthermore, an include statement evaluates to an untyped return value (or arbitrary scalar). Clean lexical scoping and deterministic type safety cannot be maintained in a statically typed language when external scripts can dynamically pollute stack frames.

#### What RHP Does Instead

1. **Static Imports Only (`use` / `import`):**
   All file and symbol dependencies are imported declaratively at compile time using literal paths or fully-qualified namespaces:
   ```php
   use App\Services\OrderService;
   use App\Models\User;
   import "./Config.rhp";
   import "./Cache.rs" as NativeCache;
   ```
   Computed expressions (e.g., `require $path;`, `import $mod;`, `include $view + '.rhp';`) are fatal compile-time errors (`RHP0120`).
2. **Build-Time Class Map & Implicit Prelude:**
   Package and dependency autoloading is moved entirely to build/install time. `vendor/autoload.rhp` is generated ahead of time by `rhp add` / `rhp install` / `rhpm` as a static class map and package manifest, not executed dynamically at startup. The compiler reads the PSR-4 namespace-to-directory mapping declared in `rhp.toml` / `composer.json`, resolves all imports, and builds the complete module dependency graph. The autoloader functions as an implicit prelude prepended to the compilation root. There is **no `spl_autoload_register()`**, zero runtime filesystem probing, and zero lazy class loading in production.
3. **Deterministic Go/Rust-Style Module Initialization Semantics:**
   Legacy PHP relied on `require_once` and `include_once` to guard against duplicate symbol declarations. In RHP, module execution follows Go/Rust semantics: each module initializes **exactly once**, in topological dependency order, inside the parent process during boot before child workers are forked. Top-level statements in an imported file execute once during master initialization; worker processes inherit this initialized immutable state via Copy-on-Write (CoW).
4. **Incremental Dev Mode Hot Reloading:**
   In development (`rhp run dev`), the server hot-reloads changed files incrementally without sacrificing static type safety. When a file changes, the file-watcher recompiles only the modified module and incrementally re-checks it against the pre-computed static dependency graph. This provides sub-millisecond dev turnaround while preserving strict compile-time type verification.

### Facade Extensibility: Runtime Macro Registration vs. Class Inheritance


#### Why Traditional Class Extension (`extends Arr`) is Forbidden

1. **Tight Coupling to Rust Internals:** Core helper classes like `Arr` and `Str` are not regular user-land classes—they are static facades wrapping optimized Rust heap allocations (like `Box<Vec<PhpValue>>` or UTF-8 string buffers). Allowing inheritance (`class CustomArr extends Arr`) would expose these internal memory boundaries and complicate the VM's optimization pipeline.
2. **Stateless Design Violations:** `Arr` and `Str` are intentionally designed as stateless utility wrappers and fluent pipeline builders. Subclassing them introduces state management confusion and thread-safety risks in a multi-threaded Tokio execution environment.

Attempting to extend a static facade results in a compile-time fatal error:
```text
Fatal Error: Cannot extend static facade class 'Arr'. Use 'Arr::macro()' to register custom methods dynamically.
```

#### Runtime Macro Registration (`::macro`)

Instead of extending the class via inheritance, developers can register custom methods dynamically at runtime:

```php
// Define a custom macro on the Arr facade
Arr::macro('toCsv', function ($delimiter = ',') {
    // Custom logic accessing the underlying collection
    return implode($delimiter, $this->all());
});

// Usage anywhere in your application
$csv = Arr::list([1, 2, 3])->toCsv();
```

#### Why Macros Work Perfectly for RHP

- **Zero Performance Cost on Core Types:** Macros are stored in a global runtime registry rather than altering the core class definition or Rust struct layouts.
- **Maintains Familiarity:** Matches the exact developer ergonomics of Laravel (`Macroable`), making migration seamless for teams upgrading high-traffic apps.
- **Thread-Safe Registration:** Macros can be registered once during the initial application bootstrap phase in the parent process, making them safely accessible across all concurrent worker threads.

### Global Helpers & Backward-Compatible AST Lowering (`Sys::*`, `phpFun::*`, & `Glob::customHelper`)

To preserve strict object-oriented facade consistency while supporting developer-friendly shorthand syntax, legacy PHP standard library functions, and user-defined global helpers, the **Pratt Parser** performs static symbol resolution and AST lowering during expression parsing:

1. **Why Not the Lexer?** The `logos` DFA lexer is strictly responsible for zero-copy tokenization and lacks grammatical context to distinguish variable names, class names, keywords, or function invocations.
2. **Pratt Parser Symbol Resolution & AST Rewriting:** When the Pratt parser encounters a function call expression (`callee(args)`), it checks:
   - **Reserved Intrinsics (`env`, `print`, `println`, `echo`, `dd`):** Rewritten directly into `Sys::env(...)`, `Sys::print(...)`, `Sys::echo(...)`, and `Sys::dd(...)` static facade calls (`ExprKind::StaticCall`), ensuring zero-copy engine optimizations and exact source span tracking.
   - **Declared User Functions:** Preserved as standard user function call nodes (`ExprKind::Call`).
   - **Legacy PHP Standard Functions (`phpFun::old_php_function()`):** Recognized via a static key-value mapping registry (`LEGACY_PHP_FUNCTIONS` / `php_function_signature_map()`) pairing legacy PHP function names (such as `array_merge`, `implode`, `strlen`, `file_get_contents`) with their canonical RHP facade call signatures (e.g., `"array_merge" => "Arr::merge(array ...$arrays): array"`). The parser rewrites calls like `array_merge($a, $b)` into `phpFun::array_merge($a, $b)` which bridges directly to `Arr::merge($a, $b)`.
   - **Unrecognized Global Helpers (Backward Support):** Automatically intercepted and lowered into `Glob::customHelper('helper_name', ...args)`, routing legacy or dynamically registered custom helpers through the `Glob` namespace container without polluting the global namespace or adding runtime lookup overhead in Development or Production modes.

```rust
let call_node = if is_reserved_intrinsic(callee_name) {
    // Rewrites to Sys::* (Sys::env(), Sys::print(), Sys::echo(), Sys::dd())
    let method = match callee_name {
        "println" => "print",
        other => other,
    };
    Expr::static_call("Sys", method, args, callee_span, span)
} else if self.is_user_defined_function(callee_name) {
    // Calls standard user function
    Expr::user_function_call(callee_name, args, callee_span, span)
} else if is_legacy_php_function(callee_name) {
    // Rewrites legacy PHP function (e.g. array_merge) to phpFun::array_merge() -> Arr::merge()
    Expr::static_call("phpFun", callee_name, args, callee_span, span)
} else {
    // Fallback: Transforms legacy custom helper into Glob::customHelper()
    Expr::static_call("Glob", "customHelper", custom_args, callee_span, span)
};
```

---

## Facades & Utility Helpers

The runtime replaces global procedural functions with expressive, static facade helpers inspired by Laravel syntax. These facades wrap optimized Rust implementations with clean fluent APIs.

### 1. Arr Facade

Provides explicit collection instantiation and chaining helpers. Standard arrays map to four high-performance collection subtypes:

- **Subtypes:** `Arr::list()` (sequential indexed list), `Arr::dict()` (insertion-ordered string-key map), `Arr::set()` (unique value set), and `Arr::hashMap()` / `Arr::map()` (universal complex key-value map).
- **Arr::list Behavior:** Designed for contiguous numerical index operations, providing seamless method-chaining and high CPU cache locality. Includes array helper methods such as `list`, `map`, `filter`, `reduce`, `reject`, and `find`.
- **Arr::dict Behavior:** Key-value map backed by `IndexMap<String, PhpValue>` retaining deterministic insertion order and $O(1)$ key lookups. Provides fluent helpers like `get`, `put`, `pull`, `has`, `keys`, `values`, `sortBy`, `diff`, and `intersect`.
- **Arr::set Behavior (Step 10):** Unique collection directly mapped to Rust `HashSet<PhpValue>`. Automatically deduplicates elements upon construction, push (`$set[] = $v`), or `$set->add($v)`. Bracket indexing (`$set[$val]`) provides $O(1)$ boolean membership checking, while `$set[$val] = true` and `$set[$val] = false` insert and remove elements. Includes set algebra (`diff`, `intersect`, `union`), higher-order methods (`map`, `filter`, `reject`, `reduce`), and native `foreach` iteration.
- **Arr::hashMap Behavior (Step 11):** Universal key-value dictionary directly mapped to Rust `HashMap<PhpValue, PhpValue>`. Supports arbitrary complex keys including arrays/lists, objects/class instances, sets, and scalars. Supports dynamic indexing (`$map[$complexKey] = $val`), fluent operations (`get`, `put`, `pull`, `has`, `remove`, `keys`, `values`, `entries`, `diff`, `intersect`, `merge`), higher-order transforms (`map`, `mapWithKeys`, `filter`, `reject`, `reduce`), and native `foreach ($map as $key => $val)` yielding complex keys.
- **Immutable Helper Methods by Default:** Calling array helper methods (such as `$my_array->sort()` or `Arr::list($my_array)->sort()`) **never mutates the original array in place**. Every transformation returns a brand-new array instance, keeping data flows clean and free of hidden side effects.
- **Explicit Variable Reassignment:** If a developer wants to update the variable with the newly sorted array, they use explicit reassignment:
  ```php
  $my_array = $my_array->sort();
  // or
  $my_array = Arr::list($my_array)->sort();
  ```
  Under the hood, this leverages RHP's internal **Copy-On-Write (COW)** and pointer mechanics, making variable replacement lightning-fast without unnecessary memory duplication or garbage collection overhead.
- **Custom Macros (`Arr::macro`):** Supports dynamic method registration bound to collection instances (`list`, `dict`, `set`, `hashMap`) without subclassing `Arr`.
- **String Callables in Functional Helpers:** Functions such as `array_map` fully support string callables referencing built-in facades and user functions (e.g. `array_map('unlink', $files)` or `array_map('trim', $items)`), eliminating the need for boilerplate anonymous closure wrappers.

#### Method Chaining & Collection Subtype Examples:

```php
// Arr::list sequential chaining
$numbers = Arr::list([1, 2, 3, 4, 5])
    ->map(fn($n) => $n * 2)
    ->filter(fn($n) => $n > 4);

// Arr::set unique collection and set algebra
$unique = Arr::set([1, 2, 2, 3, 3])
    ->add(4)
    ->diff(Arr::set([2, 3])); // {1, 4}

// Arr::hashMap with complex keys
$coordsMap = Arr::hashMap();
$coordsMap[[10, 20]] = 'Alpha Base';
$coordsMap[[30, 40]] = 'Beta Outpost';
$loc = $coordsMap[[10, 20]]; // 'Alpha Base'
```

### 2. Str Facade & Binary-Safe String Architecture

In RHP, strings are fundamentally **binary-safe raw byte structures** (`RhpString` backed by an inline 23-byte small string buffer or a reference-counted heap vector `Rc<Vec<u8>>`), matching Zend Engine's binary safety while retaining Rust's memory safety:

#### 1. Binary Safety & Raw Byte Storage
- **Arbitrary Payloads:** Reads binary files, images, network buffers, or arbitrary payloads without engine panics or UTF-8 validation rejections.
- **Legacy Japanese Multi-Byte Support:** Safely stores legacy Japanese encodings such as **Shift-JIS (SJIS / CP932)**, **EUC-JP**, and **ISO-2022-JP (JIS)** without triggering Rust UTF-8 panics.

#### 2. Utilizing the `Str` Facade & Explicit Constructors
Following RHP's design philosophy—where developers do not instantiate helper classes with `new Str()`—developers use **static factory methods and explicit encoding facades** to handle text safely:

```php
// 1. Creating a standard string (treated as raw bytes / UTF-8 safe)
$greeting = "こんにちは世界"; // Stored natively as raw UTF-8 bytes in Vec<u8>

// 2. Explicitly declaring or converting from a specific encoding (e.g., Shift-JIS)
$jisText = Str::fromEncoding($rawBytes, 'Shift-JIS');

// 3. Ensuring UTF-8 compliance via explicit facade constructors
$safeText = Str::utf8($userInput);

// 4. Converting back to raw encoding bytes
$rawJis = Str::toEncoding($greeting, 'Shift-JIS');
```

#### 3. Immutable Helpers & Explicit Reassignment
Consistent with array and collection design rules, string helper methods are **immutable by default** (returning a new instance rather than mutating buffers in place), ensuring clean data flows. Developers update variables via **explicit reassignment** leveraging RHP’s Copy-On-Write (COW) and pointer semantics:

```php
$text = "  hello world  ";

// Method chaining returns a new instance; original $text is untouched
$trimmed = $text->trim()->upper(); 

// Explicit reassignment to update the variable in place cleanly
$text = $text->trim()->upperCase(); 
```

#### 4. Summary of String Architecture

| Feature | Implementation Strategy | Benefit |
| :--- | :--- | :--- |
| **Internal Storage** | `Vec<u8>` with 23-byte SSO inside `PhpValue::String` | Binary safe; handles arbitrary bytes, images, network streams, and legacy Japanese encodings natively without panics. |
| **Instantiation** | Static facades (`Str::utf8()`, `Str::fromEncoding()`) | Avoids `new Str()` object header overhead; keeps syntax clean and performant. |
| **Mutations** | Immutable helpers + explicit reassignment (`$str = $str->method()`) | Predictable side-effect-free data manipulation combined with zero-garbage memory replacement. |

#### 5. Key Facade & Instance Methods
- **Inspection & Validation:** `Str::contains()`, `Str::startsWith()`, `Str::endsWith()`, `Str::isUtf8()`, `Str::byteLength()`, `Str::encoding()`.
- **Transformation & Slicing:** `Str::slug()`, `Str::upperCase()`, `Str::lowerCase()`, `Str::camelCase()`, `Str::pascalCase()`, `Str::snakeCase()`, `Str::trim()`, `Str::ltrim()`, `Str::rtrim()`, `Str::replace()`, `Str::substr()`, `Str::reverse()`, `Str::repeat()`, `Str::fromLast()`, `Str::afterLast()`.
  - `Str::fromLast(string $haystack, string $needle): string|false`: Returns the portion of `$haystack` starting from the last occurrence of `$needle` through to the end of the string, or `false` if not found (direct canonical replacement for legacy PHP `strrchr`).
  - `Str::afterLast(string $haystack, string $needle): string|false`: Returns the portion of `$haystack` strictly after the last occurrence of `$needle` (excluding the delimiter), or `false` if not found.
- **Encoding & Conversion:** `Str::fromEncoding()`, `Str::toEncoding()`, `Str::utf8()`, `Str::fromBytes()`, `Str::bytes()`.
- **Dynamic Macros:** `Str::macro('method', fn() => ...)` binds custom helper methods to all string instances.

### 3. HTTP Facade

Fluent HTTP client wrappers built on non-blocking async network tasks:

- **Key Utilities:** `HTTP::get()`, `HTTP::post()`, `HTTP::withHeaders()`, `HTTP::async()`.

```php
$response = HTTP::withHeaders(['Authorization' => 'Bearer token'])
    ->post('https://api.example.com/data', ['name' => 'Runtime']);
```

### 4. File Facade

High-level file I/O interface supporting both synchronous fibers and non-blocking asynchronous execution models:

- **Operations:** `File::read()`, `File::write()`, `File::exists()`, `File::delete()`, `File::rmdir()`, `File::mkdir()`, `File::makeDirectory()`, `File::parseMode()`, `File::chmod()`, `File::realpath()`, `File::dirname()`, `File::tempnam()`, `File::tmpfile()`, `File::createTempDirectory()`.
- **Directory Removal:** `File::rmdir(string $path): bool` removes an empty directory, returning `true` on success and `false` on failure (or if the directory does not exist / is not empty). The legacy procedural `rmdir()` function maps directly to `File::rmdir()`.
- **String Permission Formats:** Functions accepting octal-format file permissions (`File::mkdir`, `File::chmod`, `File::createTempDirectory`, procedural `mkdir`) strictly require string format (`"0755"`, `"0o755"`, or symbolic `"rwxr-xr-x"`). Non-string arguments (integers) or invalid modes return `false`. Permission strings are validated via `File::parseMode($mode)`. If `parseMode` fails or directory creation fails, `File::mkdir` returns `false`.
- **Temporary File & Directory Creation:** `File::tempnam()` creates unique temporary files with `0600` permissions and returns their path (with fallback to `Path::tempDir()`). `File::tmpfile()` creates auto-deleting read/write temporary streams (`fclose` removes file from disk). `File::createTempDirectory()` securely creates isolated temporary directories.
- **Canonical Path Resolution:** `File::realpath()` and procedural `realpath()` resolve relative paths, symbolic links, and `.` / `..` references, returning the canonical absolute path as a string or `false` if the path does not exist. `File::dirname()` supports directory traversal with an optional `$levels` argument (also mirrored in `Path::dirname()`). System temporary directory discovery is canonically centralized in `Path::tempDir()`.
- **Execution Models:** Standard call `File::read('app.log')` blocks the local fiber transparently. Using `Future::run(fn() => File::read(...))` or the `AFile` facade spawns a background task for non-blocking concurrent execution.

### 5. Session Facade

Session state management interface across requests:

- **Key Methods:**
  - `Session::get(string? $key = null, mixed $default = null)`: Reads a session variable, or returns all session data when called without arguments.
  - `Session::set(string $key, mixed $value)` / `Session::put(...)`: Stores a session variable.
  - `Session::has(string $key)`: Returns `true` if the session key exists and is non-null.
  - `Session::all()`: Returns a `dict` containing all active session entries.
  - `Session::forget(string $key)` / `Session::remove(...)`: Removes a session key.
  - `Session::clear()` / `Session::flush()`: Clears all session data.

### 6. Cookie Facade

HTTP cookie management interface:

- **Key Methods:**
  - `Cookie::get(string? $key = null, mixed $default = null)`: Reads a cookie value, or returns all cookies when called without arguments.
  - `Cookie::set(string $key, mixed $value, ...)` / `Cookie::put(...)`: Stores a cookie value (converted to string).
  - `Cookie::has(string $key)`: Checks whether a cookie is present.
  - `Cookie::all()`: Returns a `dict` of all active cookies.
  - `Cookie::forget(string $key)` / `Cookie::delete(...)`: Removes a cookie.
  - `Cookie::clear()`: Clears all cookies.

### 7. Request Facade & Input Formatting

HTTP request inspection, parameter retrieval, and strict type casting:

- **Key Methods:**
  - `Request::get(string? $key = null, mixed $default = null)`: Reads a request parameter (query parameter or body payload), or returns all parameters when called without arguments.
  - `Request::all()`: Returns a `dict` containing all active request parameters.
  - `Request::only(array|list|...string $keys)`: Filters and extracts only the specified keys. Supports both array lists `Request::only(['user', 'email'])` and variadic arguments `Request::only('user', 'email')`.
  - `Request::has(string $key)`: Checks if a request parameter exists.
  - `Request::set(string $key, mixed $value)`: Sets a parameter on the request object.
  - `Request::merge(array $data)`: Merges an array or dict of parameters into the request object.
  - `Request::format(array $typeMap)`: Formats and converts request parameters in-place on the request object.

- **Default String Values:**
  All incoming request values (query string parameters and request bodies) are strings by default. Numeric, boolean, and other raw inputs default to string representation until formatted.

- **Type Formatting with `Request::format`:**
  To cast and enforce types on the request object, use `Request::format(...)`:
  ```php
  // Both quoted string types and bare type keywords are supported:
  Request::format([
      'param1' => 'int',
      'param2' => bool,
      'rate'   => float,
      'title'  => string,
  ]);

  $param1 = Request::get('param1'); // Returns int (e.g. 123)
  $param2 = Request::get('param2'); // Returns bool (true/false)
  ```

  **Parser Disambiguation:**
  The parser does not get confused by bare type keywords (`int`, `bool`, `float`, `string`, etc.) in array values.
  - Statement-level typed variable declarations (`int $x = 10;`) are disambiguated by checking for a trailing variable token (`$var`).
  - Function and method signatures (`function foo(int $x): bool`) are delimited by parameter/return delimiters `(` and `:`.
  - Inside array literals and expression positions, type keywords are parsed as value tokens that resolve directly to their type name string (`"bool"`, `"int"`, etc.), making both `['param2' => bool]` and `['param2' => 'bool']` 100% unambiguous in the grammar.

- **Deprecation of Superglobals:**
  Direct use of PHP superglobals (`$_GET`, `$_POST`, `$_SESSION`, `$_COOKIE`) is strongly discouraged in RHP. Developers must use facade styles (`Request::get()`, `Session::get()`, `Cookie::get()`). The RHP linter (`rhp run lint`) automatically issues a `deprecated-superglobal` warning when legacy superglobals are detected.

### 8. Image Facade

Fluent image manipulation utilities leveraging native underlying graphics libraries:

- **Key Methods:** `Image::make()`, `Image::resize()`, `Image::crop()`, `Image::save()`.

```php
Image::make('photo.jpg')
    ->resize(300, 200)
    ->save('thumbnail.jpg');
```

### 9. URL Facade

URL generation, route inspection, and request URL analysis:

- **Key Methods:** `URL::to()`, `URL::route()`, `URL::current()`, `URL::full()`.

### 10. Trace & Telemetry Facades (OpenTelemetry Observability)

Native Tier 1 static facades providing enterprise-grade, zero-overhead distributed tracing and metrics conforming strictly to the OpenTelemetry specifications and W3C Distributed Tracing standards:

- **W3C Distributed Trace Context:** Automatic extraction and injection of W3C `traceparent` (`00-{trace_id}-{span_id}-{flags}`) and `baggage` headers across incoming worker requests and outbound HTTP client calls.
- **Hierarchical Span Lifecycle:**
  - `Trace::startSpan(string $name, array? $options = null)`: Starts a new active span with kind (`SERVER`, `CLIENT`, `INTERNAL`, `PRODUCER`, `CONSUMER`), attributes, and parent linking.
  - `Trace::endSpan(array? $status = null)`: Closes the current active span, calculates nanosecond duration, and moves it to the completed spans store.
  - `Trace::span(string $name, callable $fn, array? $attributes = null)`: Helper closure wrapper that automatically starts a span, enters it as active, executes `$fn`, records uncaught exceptions or panics as semantic error events, sets status to `OK` or `ERROR`, and ends the span.
  - `Trace::setAttribute(string $key, mixed $value)`: Associates string, numeric, boolean, or array attributes to the active span.
  - `Trace::addEvent(string $name, array? $attributes = null)`: Records a timestamped event with metadata on the active span.
  - `Trace::recordException(string $type, string $message, string? $stackTrace = null)`: Records a semantic exception event and marks the span status as `ERROR`.
  - `Trace::traceId()`, `Trace::spanId()`, `Trace::parentSpanId()`, `Trace::isRecording()`: Contextual distributed ID inspection.
- **High-Precision Metrics Engine:**
  - `Trace::counter(string $name, float $delta = 1.0, array? $attributes = null)`: Monotonically increasing or decreasable counters.
  - `Trace::gauge(string $name, float $value, array? $attributes = null)`: Instantaneous point-in-time value tracking (e.g. queue depth, memory usage).
  - `Trace::histogram(string $name, float $value, array? $attributes = null)`: High-precision distribution tracking computing count, sum, min, max, avg, and exact percentiles ($p50$, $p90$, $p95$, $p99$).
  - `Trace::metricSummary(string $name)`: Returns a structured summary dict with calculated statistics and percentiles.
- **OpenTelemetry Protocol (OTLP) Exporters:**
  - `Trace::exportOtlp()`: Canonical OTLP/HTTP JSON `/v1/traces` export.
  - `Trace::exportOtlpMetrics()`: Canonical OTLP/HTTP JSON `/v1/metrics` export.
  - Direct compatibility with OpenTelemetry Collector, Jaeger, Honeycomb, Datadog, and New Relic.
- **Native Sentry & Datadog APM Bridges:**
  - `Trace::exportSentry(string $type, string $message)`: Emits Sentry event JSON including exception metadata, stack frames, and active trace context.
  - `Trace::exportDatadog()`: Emits Datadog APM trace JSON format.
- **Auto-Instrumentation Hooks:**
  - Incoming requests: `WorkerRequest` extracts `traceparent` and starts a root `SERVER` span, recording status and populating `WorkerResponse::trace_id` and `span_id`.
  - Outgoing HTTP client: `HTTP::get` and `HTTP::post` auto-instrument `CLIENT` spans and inject the active W3C `traceparent` header.
  - Database queries: `DB::*` auto-instruments `CLIENT` spans with semantic attributes.

### 11. Path Facade

Expressive path manipulation, path parsing, extension inspection, and filesystem pattern matching:

- **Key Methods:**
  - `Path::basename(string $path, string? $ext = null): string`: Returns the trailing component (filename) of a path. If `$ext` is provided, any matching trailing suffix is stripped.
  - `Path::dirname(string $path, int $levels = 1): string`: Returns the parent directory name, traversing `$levels` upwards.
  - `Path::extname(string $path): string`: Returns the extension portion of a path including the leading dot (e.g. `".php"` or `".json"`), or empty string if no extension exists.
  - `Path::parse(string $path): dict`: Deconstructs a path into an associative dictionary containing `root`, `dir`, `base`, `ext`, and `name` properties:
    ```php
    $parsed = Path::parse('/var/www/index.rhp');
    // Returns:
    // [
    //   'root' => '/',
    //   'dir'  => '/var/www',
    //   'base' => 'index.rhp',
    //   'ext'  => '.rhp',
    //   'name' => 'index'
    // ]
    ```
  - `Path::isAbsolute(string $path): bool`: Returns `true` if the path is absolute (`/` or Windows drive letter `C:\`), or `false` otherwise.
  - `Path::tempDir(): string`: Returns the system temporary directory path (canonical replacement for legacy `sys_get_temp_dir()`).
  - `Path::glob(string $pattern, int $flags = 0): list<string>`: Searches for all pathname patterns matching `$pattern` using standard filesystem globbing rules (canonical replacement for legacy `glob()`).

### 12. Socket Facade

Low-level networking and stream socket listeners:

- **Key Methods:**
  - `Socket::server(string $address): resource|false`: Creates a stream socket server bound to the specified transport address (e.g. `'tcp://127.0.0.1:0'`) and returns a stream socket handle (canonical replacement for legacy `stream_socket_server()`).
  - `Socket::getName(resource $handle, bool $want_peer = false): string|false`: Retrieves the local socket name (or remote peer address if `$want_peer` is `true`), e.g. `'127.0.0.1:54321'` (canonical replacement for legacy `stream_socket_get_name()`).
  - `Socket::close(resource $handle): bool`: Closes the stream socket server listener. Socket handles are also fully integrated with procedural `fclose($handle)`.

### 13. Binary Facade

High-performance binary data inspection, hexadecimal conversions, and cryptographically secure random byte generation:

- **Key Methods:**
  - `Binary::bin2hex(string $bytes): string` / `Binary::toHex(...)`: Converts raw binary bytes into their hexadecimal string representation (canonical replacement for legacy `bin2hex()`).
  - `Binary::hex2bin(string $hex): string|false` / `Binary::fromHex(...)`: Decodes a hexadecimal string into raw binary bytes, or returns `false` on malformed hex input (canonical replacement for legacy `hex2bin()`).
  - `Binary::randomBytes(int $length): string` / `Binary::random(...)`: Generates `$length` cryptographically secure pseudo-random bytes via OS CSPRNG (canonical replacement for legacy `random_bytes()`).

### 14. Sys Facade & Process Intrinsics

System environment, execution delays, and process intrinsics:

- **Key Methods:**
  - `Sys::usleep(int $microseconds)`: Delays execution for the specified number of microseconds (canonical replacement for procedural `usleep()`).
  - `Sys::sleep(int $seconds): int`: Delays execution for the specified number of seconds (canonical replacement for procedural `sleep()`).
  - `Sys::osEnv(string? $key = null, mixed $default = null): mixed`: Retrieves host OS process environment variables (`std::env::var`). If `$key` is omitted, returns an associative array of all OS variables.
  - `Sys::env(string? $key = null, mixed $default = null): mixed`: Retrieves variables from `.env` files located at the script (`index.rhp`) location or execution directory following Vite resolution hierarchy (`.env`, `.env.local`, `.env.[mode]`, `.env.[mode].local`). In dev mode, process restarts automatically on `.env` file changes (no in-memory hot reloading). If `$key` is omitted, returns an associative array of all loaded env variables.
  - `Sys::print(...)` / `Sys::echo(...)`: Native Rust-formatted standard output.

---

## Asynchronous Non-Blocking Concurrent Core

- **Synchronous-By-Default Execution Model:** Helpers and standard library calls execute line-by-line synchronously on local execution fibers without blocking underlying OS worker threads.
- **Dart-Style Future Facade API (`Future` class):**
  - `Future::run(callable $fn)`: Spawns a background task on the Tokio worker pool without holding up subsequent local code.
  - `Future::delayed(int $milliseconds, callable $fn = null)`: Non-blocking yield/delay using Tokio timers (`tokio::time::sleep`). If a closure is provided, executes and returns its result after the delay.
  - `Future::value(mixed $value)`: Immediately wraps a value into a completed `Future` instance synchronously.
  - `Future::error(mixed $error)`: Immediately returns a rejected/failed `Future` wrapping an error or exception.
  - `Future::all(array $tasks)`: Concurrently runs an array of closures (or Futures) and directly evaluates and returns an array of resolved values without requiring an explicit `->wait()` chain.
  - `Future::any(array $tasks)`: Concurrently runs an array of closures (or Futures) and directly evaluates and returns the result of whichever task completes first without requiring an explicit `->wait()` chain.
  - `Future::defer(callable $fn)`: Registers a post-response callback in the request queue executed after the HTTP response payload is flushed to the client (replacing stand-alone `defer()`).

- **Asynchronous Tokio Facades (`AFile`, `AHTTP`, `ADB`):**
  - Dispatches non-blocking I/O operations directly to background Rust Tokio threads without blocking the current thread or execution.
  - `AFile`: Asynchronous non-blocking file operations (`read`, `write`, `exists`, `delete`, `append`, `size`).
  - `AHTTP`: Asynchronous non-blocking HTTP requests (`get`, `post`, `put`, `delete`, `patch`, `withHeaders`).
  - `ADB`: Asynchronous non-blocking database queries (`table`, `find`, `get`, `select`, `insert`, `update`, `delete`, `query`, `raw`, and fluent `ADBQuery`).

- **Rust-Like `Future` State Model (`Poll::Pending` / `Poll::Ready`):**
  - Future handles expose internal state matching Rust's `Poll` semantics:
    - `$future->state` / `$future->getState()`: Returns `"Pending"` or `"Ready"`.
    - `$future->isPending()`: Returns `true` while the background Tokio task is running.
    - `$future->isReady()` / `$future->isCompleted()`: Returns `true` once resolved.
    - `$future->poll()`: Non-blocking probe returning `null` if pending, or the resolved value if ready.
    - `$future->wait()`: Synchronously awaits completion and returns the resolved value.

- **Strict Elimination of the `await` Keyword (No Function Coloring):**
  - RHP eliminates function coloring by avoiding the `await` keyword completely.
  - For synchronous, straightforward blocking execution, developers use `File`, `DB`, and `HTTP`.
  - For asynchronous execution, developers use `AFile`, `ADB`, `AHTTP`, or `Future::run()`, and synchronize values with `$future->wait()` or `Future::all([ ... ])`.
  - Typing `await` triggers a compile error directing developers to synchronous facades or `->wait()`.

- **Formatted Output Intrinsics (`echo` & `print`):**
  - `Sys` contains two functions: `echo` and `print`.
  - `echo` / `Sys::echo(...)`: Compiles directly to Rust `print!()` (prints on the same line without a trailing newline).
  - `print` / `Sys::print(...)`: Compiles directly to Rust `println!()` (prints WITH a trailing newline `\n`).
  - **Direct Rust Parameter Compilation:** Format strings compile directly to native Rust formatting functions with function parameters passed as-is.
  - **No C Language Style Support:** RHP intentionally does **not** support C-style printf format specifiers (`%d`, `%s`, `%f`, `%x`, etc.). All template placeholders use Rust formatting parameters:
    - `{}`: Value placeholder (`Sys::print("Age: {}, Name: {}", 30, "Bob")`)
    - `{:.2}`: Floating-point precision (`Sys::print("{:.2}", 3.141592)` -> `3.14`)
    - `{:05}`: Integer zero padding (`Sys::print("{:05}", 42)` -> `00042`)
    - `{:x}`: Lowercase hexadecimal (`Sys::print("{:x}", 255)` -> `ff`)
    - `{:b}`: Binary formatting (`Sys::print("{:b}", 5)` -> `101`)
  - **No `Sys::println`:** There is no function like `Sys::println` in RHP. Only `echo` and `print` exist. Invoking `Sys::println(...)` fails with `UndefinedFacadeMethod`.

#### Concurrent execution using `Future::join()` / `Future::all()`:

```php
[$user, $posts] = Future::join([
    fn() => DB::table('users')->find($id),
    fn() => HTTP::get("https://api.example.com/posts?user={$id}")->json()
])->wait();

// Global join sugar
[$users, $stats] = join([
    fn() => DB::table('users')->get(),
    fn() => DB::table('stats')->get(),
])->wait();
```

#### First-to-complete resolution using `Future::select()` / `Future::any()`:

```php
$fastestResponse = Future::select([
    fn() => HTTP::get('https://primary-mirror.com/data')->json(),
    fn() => HTTP::get('https://secondary-mirror.com/data')->json()
])->wait();

// Global select sugar
$fastest = select([$f1, $f2])->wait();
```

#### Timeouts & Fallbacks with `Future::timeout()`:

```php
// Enforce 250ms deadline with fallback
$result = Future::timeout(
    HTTP::get('https://external-service.com/api'),
    250,
    ['cached' => true]
)->wait();

// Fluent instance method
$result = $future->timeout(500, "fallback_response")->wait();
```

#### Non-blocking delay using `Future::sleep()` / `Future::delayed()`:

```php
Future::sleep(500)->wait(); // Non-blocking timer
$delayedResult = Future::delayed(500, fn() => 'Execution resumed after 500ms');
```

#### CPU-heavy / Blocking C Work: `Task::blocking()`:

```php
// Offload CPU-bound hashing or blocking C tasks off the request fiber
$hash = Task::blocking(fn() => Crypt::hash("sha256", $largePayload))->wait();
```

#### Offloaded Background Work: `Task::dispatch()` & `task()`:

```php
// Fire-and-forget dispatch to isolated task worker pool (returns void, non-future)
task(fn() => DB::table('audit_logs')->insert(['event' => 'user_signup']));
```

#### Concurrency Rate Limiting with `Semaphore`:

```php
$sem = Semaphore::create(5);
$result = $sem->run(fn() => HTTP::get('https://rate-limited-api.com'));
```

#### Register post-response hook with `Future::defer()` / `defer()`:

```php
defer(fn() => Log::info('Request processed successfully'));
```

---

## Process Model & Database Pooling

### Supervisor Architecture & Pre-Forked Worker Pool

- **Persistent Boot Memory Model:** The supervisor parent process parses and compiles the framework and `index.rhp` once into an immutable state (`Arc<EngineState>`), shared across pre-forked workers via OS Copy-on-Write (CoW).
- **Strict Pre-Fork Single-Thread Invariant:** The master process remains strictly single-threaded during boot. It does NOT initialize database connections, open network sockets, or launch Tokio runtimes prior to forking. Violations (e.g. calling `DB::*` or `Future::*` during boot) throw a fatal runtime error.
- **Post-Fork Connection Pooling:** Each pre-forked worker process initializes its own Tokio async reactor and database connection pool (`sqlx`, Redis) *after* the fork completes. Each worker checks out connections instantly during active requests without cross-process IPC or lock contention.
- **Zero Bootstrap Overhead for Requests:** Workers process incoming HTTP requests in isolated request bump arenas (`RequestArena`), dropping memory in $O(1)$ time upon request completion.
- **Centralized Structured Logging (`Log` Subsystem):** Unified core call-site API (`Log::debug` .. `Log::emergency`) backed by a swappable `LogHandler` trait and zero-config default handler (pretty ANSI in dev, newline-delimited JSON in prod). Automatically injects active Fiber ID, Request ID (`x-request-id`), and OpenTelemetry Trace/Span IDs with sub-nanosecond lazy evaluation level filtering.

---

## Dual-Engine Execution Modes (Development vs Production Mode)

### Overview & Execution Modes Strategy

- **Development Mode (`rhp run dev` / `rhp dev`):** Direct AST Execution via Tree-Walking Interpreter. Evaluates AST nodes directly in memory using recursive pattern matching without emitting bytecode. Delivers instant cold startup times and sub-millisecond hot reloading. For web applications (scripts referencing `$_SERVER`, `$_GET`, `$_POST`, `HTTP_HX_REQUEST`, or rendering HTML), it automatically launches the interactive HTTP server on port 8080.
- **Production / Build Mode (`rhp run build` / `rhp build`):** Register-based Bytecode VM with optional JIT (Cranelift) compilation. Lowers AST into linear IR opcode streams executed within a Tokio multi-worker execution pool for maximum throughput. Launches with JIT acceleration for web applications.
- **Dedicated Web Server Mode (`rhp serve`):** High-performance HTTP server routing requests into zero-bootstrap isolated worker request VMs with superglobals (`$_SERVER`, `$_GET`, `$_POST`, `HTTP_HX_REQUEST`).
- **Entrypoint & Target File Resolution:**
  - When running `rhp run dev` or `rhp run build` without a file argument, the CLI automatically picks `index.rhp` (or `app.rhp`) in the current working directory (`pwd`).
  - An explicit script file or project directory can be passed via `--file` (`rhp run dev --file="app.rhp"`), `-f <path>`, or as a positional path argument (`rhp run dev examples/todo`).
  - Use `--port <PORT>` / `-p <PORT>` to configure the HTTP listening port (default: 8080).
  - Use `--cli` to force one-shot CLI execution of web scripts instead of launching the server.

### Developer Experience Framework (`rhp run dev`)

- **Interactive Web Server & Reactive UI:** Auto-launches on port 8080 when running web applications (e.g. `examples/todo`), serving live HTMX and Alpine.js frontends with instant request worker dispatch.
- **Hot Reloading:** File-watching engine powered by the `notify` crate. Re-parses changed files on the fly via Logos/Pratt parser, invalidating in-memory AST cache nodes without restarting persistent server state.
- **Exact Stack Traces & Source Maps:** Precise source span tracking (`Span { file_id, start, end, line, col }`) attached directly across AST nodes. Translates runtime errors directly to source file locations without requiring IP-to-bytecode line-table offset translation.
- **Interactive Debugging (DAP Protocol):** Integrated Debug Adapter Protocol (`dap-rs`) server listening on a configurable port. Execution traps checked via atomic execution flags in the evaluator loop for breakpoints and local environment scope inspection.
- **Integrated Code Coverage Engine:** AST execution counter tracking executed nodes during test runs, exported directly to LCOV (`coverage.info`) format.

### Implementation Code Sketch

```rust
// CLI Dispatch Logic

pub enum RunMode {
    Dev { hot_reload: bool, dap_port: Option<u16> },
    Build { jit_enabled: bool, opt_level: u8 },
}

pub fn execute(mode: RunMode, ast: &ASTNode, env: &mut Environment) -> Result<Value, RuntimeError> {
    match mode {
        RunMode::Dev { .. } => eval_expr(ast, env),
        RunMode::Build { jit_enabled, .. } => {
            let bytecode = compile_to_bytecode(ast)?;
            VM::new(bytecode, jit_enabled).run()
        }
    }
}

// Direct Recursive AST Evaluator (Dev Mode)

pub fn eval_expr(node: &ASTNode, env: &mut Environment) -> Result<Value, RuntimeError> {
    check_dap_breakpoints(&node.span)?;
    track_coverage(&node.span.id);

    match &node.kind {
        ASTKind::BinaryOp { op, left, right } => {
            let lhs = eval_expr(left, env)?;
            let rhs = eval_expr(right, env)?;
            apply_binary_op(op, lhs, rhs)
        }
        ASTKind::FunctionCall { callee, args } => {
            invoke_func(callee, args, env)
        }
        ASTKind::Literal(val) => Ok(val.clone()),
    }
}
```

### Execution Matrix

| Feature / Dimension | Development Mode (`rhp run dev`) | Production Mode (`rhp run build`) |
| :--- | :--- | :--- |
| **Execution Pipeline** | Direct Tree-Walking AST Interpreter | Register Bytecode VM + Cranelift JIT |
| **Reload Strategy** | Instant AST Node Invalidation & Re-parse | AOT / Compiled Bytecode Artifacts |
| **Startup Latency** | Near-Zero Cold Start (<5ms) | Requires Compilation Pass |
| **Throughput** | Optimized for Rapid Feedback | Maximum Ops/Sec & Cache Locality |
| **Developer Ergonomics** | DAP protocol, exact source maps, LCOV coverage | Production logging & telemetry |

---

## Technical Language Construction Architecture (20 Technical Points)

1. **Frontend Lexical Analysis Engine**: Implement a deterministic finite automaton (DFA) based lexer using the `logos` crate to tokenize source code files with zero-copy string slicing.
2. **Grammar & Expression Parsing**: Build a custom Pratt parser combined with combinator parsing to construct a strongly-typed Abstract Syntax Tree (AST) representing the program's logical structure.
3. **Type System Strategy (Medium / Gradual)**: Enforce strict type signatures across function and method boundaries while utilizing dynamic type inference within function bodies to preserve clean developer ergonomics.
4. **Intermediate Representation (IR) Lowering**: Translate the typed AST into flat, compact linear bytecode instructions optimized for execution within a custom virtual machine.
5. **Virtual Machine Execution Engine**: Design a native Rust register-based bytecode VM loop to achieve fast startup times and efficient low-level instruction dispatching.
6. **Just-In-Time (JIT) Compilation Pipeline**: Integrate the `Cranelift` compiler backend to conditionally compile hot execution loops and long-lived functions into native machine code at runtime.
7. **Dynamic Value Enum Representation**: Define a unified core `PhpValue` Rust enum capable of representing primitive and complex types, utilizing copy-on-write semantics for strings and arrays.
8. **Subtyped Collection Architecture (Arr::list)**: Map sequential lists directly to underlying Rust `Vec<PhpValue>` structures to maximize CPU cache locality during iteration.
9. **Subtyped Collection Architecture (Arr::dict)**: Map key-value dictionaries with strict insertion ordering to Rust `IndexMap<String, PhpValue>` structures.
10. **Subtyped Collection Architecture (Arr::set)**: Map unique collections directly to Rust `HashSet<PhpValue>` structures.
11. **Subtyped Collection Architecture (Arr::map)**: Implement universal general key-value dictionaries supporting complex keys using Rust `HashMap<PhpValue, PhpValue>` structures.
12. **Three-Tier Facade Architecture & Instantiation Guard**: Establish an object-oriented facade standard library organized into **Tier 1** (built-in native engine facades like `Str`, `Arr`, `Future`, `Log`, `DB`, `Memory`), **Tier 2** (custom Rust plugins/crates included via AOT builds), and **Tier 3** (script-land static facades), protected by an engine-level `is_static_only` flag that halts illegal instantiation attempts (e.g., `new Int()`) with a fatal error.
13. **Persistent Parent Process Architecture**: Boot, parse, and compile application code inside a long-lived parent process into an immutable memory state (`Arc<EngineState>`) to avoid per-request bootstrap overhead.
14. **Worker Process Isolation & Concurrency**: Spawn multi-threaded worker tasks or use process-level copy-on-write models to handle incoming requests concurrently against the shared parent state.
15. **Database Connection Pooling**: Manage persistent database connection pools centrally within the parent process, allowing workers to check out connections instantly during active requests.
16. **Synchronous-by-Default Execution Model**: Design local execution fibers to run standard helpers and I/O calls (`File::read()`, `DB::table()`) sequentially and blocking by default for predictable, linear developer ergonomics.
17. **Standardized Central Logging & Swappable Handlers**: Expose a unified RFC 5424 `Log` call-site interface with trait-backed swappable backends (`LogHandler`), dedicated channel routes (`Log::channel("security")`), zero-config pretty/JSON stdout handlers, automatic fiber/request/trace context propagation, sub-nanosecond lazy level evaluation, and leak-free test isolation (`Log::fake()`).
18. **Post-Response Defer Execution Hooks (`Future::defer`)**: Implement `Future::defer()` to register post-response callbacks in a dedicated request queue executed strictly *after* the HTTP response payload has been flushed to the client, preventing background tasks from impacting request latency.
19. **Dart-Style Future Concurrency Core (`Future` Facade)**: Provide non-blocking background task execution via the `Future` class (`Future::run`, `Future::delayed`, `Future::all`, `Future::any`) which accepts closures directly to evaluate parallel task joins and races cleanly without redundant `->wait()` chains.
20. **Memory Ownership & Safety Enforcement**: Leverage Rust’s compile-time borrow checker and ownership model (`Send + Sync`) to guarantee absolute memory safety and eliminate data races across concurrent worker threads without relying on a traditional tracing garbage collector.

### Deep Dive: Memory Ownership & Safety Enforcement (Technical Point #20)

#### 1. Zero Tracing Garbage Collector & Deterministic RAII
- **Zero GC Overhead & Pause Times:** Unlike legacy runtimes (PHP, JVM, Node.js, Go) that incur stop-the-world pauses and background cyclic GC sweeps, RHP operates 100% free of a tracing garbage collector (`Memory::isGcFree() == true`, `Memory::gcRuns() == 0`, `Memory::gcPauseMs() == 0.0`).
- **Deterministic Scoped Destruction ($O(1)$ Cleanup):** Variables, collections, and call frame registers are deallocated immediately upon exiting their lexical block, fiber, or worker request via Rust's RAII drop semantics.
- **Memory Scopes (`Memory::scope`):** User code can execute intensive sub-routines inside `Memory::scope(fn() => ...)`; intermediate values allocated within the scope are dropped instantly upon return, returning only the desired result.

#### 2. Copy-On-Write (COW) Memory Architecture
- **Immutable Sharing:** Assigning collections (`$copy = $orig;`) shares the underlying heap buffer (`Rc<RefCell<...>>`) with zero allocation overhead.
- **Detachment on Mutation:** Hot mutations (`$copy[0] = 99;` or `$copy[] = 100;`) detect `strong_count > 1` and transparently detach into an independent buffer, recording telemetry (`Memory::cowDetachments()`).
- **Small-String-Optimization (SSO):** Strings up to 23 bytes (`RhpString::Inline`) are stored directly on the stack without heap allocation.

#### 3. Compile-Time Data Race Elimination Across Worker Threads
- **Thread Boundary Isolation:** Active execution values (`PhpValue`) are strictly `!Send` and `!Sync` due to thread-local reference counting. The Rust compiler statically forbids sending active VM values directly across threads.
- **Immutable Snapshots (`FrozenValue`):** Cross-thread data sharing (e.g., `WorkerRequest`, `Future::run`, `ParentProcess` state) requires conversion to `FrozenValue` (`Send + Sync + 'static'`), eliminating data races at compile time.
- **Worker Isolation:** Each worker thread in `WorkerPool` executes an isolated VM with thread-local CoW states (`CoWState`). Mutations to static properties or globals are scoped to the individual request and never leak across threads.

#### 4. Prevention of Cyclic Leaks at the Language Boundary
- Pass-by-reference (`&$param`) and closure capture-by-reference (`use (&$var)`) are strictly forbidden at the type checker level (`PassByReferenceForbidden`, `ClosureReferenceCaptureForbidden`).
- By eliminating reference variables and mutable closure upvalues, cyclic reference graphs between closures and collections are impossible, removing the primary cause of memory leaks in dynamic languages without requiring a cyclic GC.

#### 5. Tier 1 Native Static Facade: `Memory`
| Method | Return Type | Description |
| :--- | :--- | :--- |
| `Memory::usage()` | `int` | Current estimated allocated memory in bytes |
| `Memory::peak()` | `int` | Peak allocated memory in bytes |
| `Memory::isGcFree()` | `bool` | Returns `true`, verifying complete absence of a tracing GC |
| `Memory::gcRuns()` | `int` | Always returns `0` (zero GC cycles) |
| `Memory::gcPauseMs()` | `float` | Always returns `0.0` (zero GC pause time) |
| `Memory::cowDetachments()` | `int` | Total number of Copy-On-Write detachments executed |
| `Memory::stats()` | `dict` | Comprehensive dictionary of memory, ownership, and GC metrics |
| `Memory::scope(callable)` | `mixed` | Executes closure in a scoped arena, reclaiming intermediate allocations immediately |
| `Memory::assertThreadSafe($val)` | `bool` | Asserts that `$val` satisfies cross-thread boundary safety without data races |
| `Memory::resetPeak()` | `void` | Resets peak memory tracking to current usage |
| `Memory::leakCheck()` | `dict` | Asserts zero memory leaks in the current scope |
| `Memory::arenaStats()` | `dict` | Telemetry on request arena allocation, capacity, reset count, and zero-GC invariant |
| `Memory::resetArena()` | `dict` | Explicitly drops and resets the request arena, running any pending DropList resource hooks |

---

### Deep Dive: Compile-Time Cycle Prevention & Request-Scoped Arena Allocation

#### 1. Compile-Time AST Linting Against Cyclic References
- **Closure Capture Inspection (`CyclicClosureCaptureForbidden`):** During AST type checking and static analysis, the compiler inspects closures and arrow functions. If a closure assigned to an object property captures `$this` (either explicitly via `use ($this)` or implicitly via `$this->...` property access in arrow functions), the compiler flags a static error (`CyclicClosureCaptureForbidden`).
- **Static Closures Allowed:** Closures declared with `static fn(...) => ...` or `static function(...) { ... }` cannot capture `$this` and are safely permitted as property callbacks.
- **Explicit Weak References for Circular Links (`CyclicReferenceRisk`):** Bidirectional relationships (e.g. parent-child tree nodes, listener lists) cannot directly store strong owning references back to their parent. Direct assignments like `$child->parent = $this;` trigger `CyclicReferenceRisk` at compile time.
- **Tier 1 Native `Weak` Facade:** To form valid bidirectional links, developers wrap the target using `Weak::to($obj)`.
  - `Weak::to($obj)`: Wraps an object in an ephemeral `WeakReference` backed by Rust's `std::rc::Weak<RefCell<VmObject>>`, incrementing the weak reference count without incrementing the strong reference count.
  - `Weak::get($ref)`: Rehydrates the target object if still allocated, or returns `null` if dropped.
  - `Weak::isValid($ref)`: Fast boolean check returning whether the referenced object is still alive.

#### 2. Request-Scoped Arena Allocation (`RequestArena`)
- **Fast Bump Allocation:** Temporary per-request allocations (byte buffers, slices, intermediate strings) are allocated sequentially from continuous pre-allocated memory chunks via bump pointers with 8-byte alignment.
- **Instantaneous $O(1)$ Bulk Drop:** When a request completes in a child worker, the entire arena buffer is reset in $O(1)$ time (`finish_request()`), resetting the bump pointer to 0 without individual object traversal.
- **Chunk Retention & Zero Fragmentation:** Chunks allocated during high-water requests are retained across requests, avoiding expensive OS heap re-allocations (`mmap`/`malloc`) and heap fragmentation.
- **Deterministic Non-Memory Resource Cleanup (`DropList`):** Non-memory OS resources (database transactions, open file descriptors, network sockets) are registered in the arena's `DropList` and cleanly closed upon request termination before memory pointers are reset.

#### 3. Parent vs. Child Worker Process Tiering
- **Immutable Parent Framework State:** The parent process boots, parses, and compiles framework code once into immutable `Arc<EngineState>` (bytecode IR, type hierarchy, class definitions, and constants).
- **Zero-GC Worker Execution:** Child worker VMs inherit the pre-compiled parent state and execute requests using a fresh `RequestArena`. Cleanup at request completion is instantaneous and zero-overhead:
  - `gc_runs`: strictly 0
  - `gc_pause_ms`: strictly 0.0
  - `zero_gc_drop`: strictly true
  - Telemetry is automatically captured in `WorkerResponse::arena_drop()`.

---

### Tooling & Code Intelligence Pipeline (`rhp run lint`)

#### 1. Architectural Heritage & Design Principles
Inspired by [Carthage Software Mago](https://github.com/carthage-software/mago), RHP integrates an AST-guided developer tooling pipeline directly into the compiler binary under `rhp run lint`. Rather than requiring separate external linters (PHPStan, Psalm, PHP-CS-Fixer), RHP provides a single native Rust command that:
1. Parses source code into concrete ASTs and token streams with span tracking.
2. Auto-formats code according to PER Coding Style (PER-CS 2.0).
3. Infers and inserts explicit type signatures before untyped variables, parameters, and properties.
4. Normalizes naming conventions across all declarations and references.
5. Typechecks AST boundaries and emits diagnostics in machine-readable JSON matching Carthage Mago's schema.

#### 2. PER-CS Code Formatting Invariants
- **4-Space Indentation:** All block nesting levels, function bodies, class declarations, and multi-line array literals strictly use 4 spaces. Hard tabs (`\t`) are normalized to 4 spaces.
- **Brace Conventions:** K&R / 1TBS style for control flow blocks (`if`, `while`, `for`, `match`) and functions; PSR-12 class body alignment.
- **Operator Spacing:** Single surrounding space for all binary and assignment operators (`+`, `-`, `*`, `/`, `==`, `!=`, `=>`, `=`).
- **Verbatim Literal Preservation:** Single-quoted, double-quoted, heredoc/nowdoc string literals, and comments (inline `//`, block `/* ... */`, and docblocks `/** ... */`) are preserved verbatim with exact byte ranges.

#### 3. Automated Type Inference & Array Classification
When variables or function parameters are declared without explicit types, the inferencer evaluates initializers:
- **Primitives:** Infers `string`, `int`, `float`, `bool` from scalar literals (`$x = ''` $\rightarrow$ `string $x = ''`).
- **Array Literal Classification:**
  - Non-empty, sequential integer-indexed or unkeyed arrays: inferred as `list` (`[1, 2, 3]` $\rightarrow$ `list $items = [1, 2, 3];`).
  - Non-empty arrays where all keys are string literals: inferred as `dict` (`['status' => 'ok']` $\rightarrow$ `dict $payload = ...;`).
  - Non-empty arrays with integer, mixed, or complex keys: inferred as `hashMap` (`[1 => 'first', 2 => 'second']` $\rightarrow$ `hashMap $map = ...;`).
  - Empty array declarations: inferred as `array` (`[]` $\rightarrow$ `array $buffer = [];`).
- **Function Parameter Defaults:** `function process($timeout = 30, $items = [1, 2])` $\rightarrow$ `function process(int $timeout = 30, list $items = [1, 2])`.
- **Class Property Defaults:** Properties initialized with defaults receive typed declarations (`public int $retries = 3;`).
- **Non-Destructive Annotation Policy:** Existing user-written type hints are strictly preserved. If an existing annotation contradicts the assigned value, a typecheck diagnostic is emitted without mutating user code.
- **Ambiguity Fallback:** If a type cannot be statically proven, or if variables are dynamically reassigned to incompatible types, the linter leaves the variable untyped without failing.

#### 4. Naming Convention Enforcement & Scope-Wide Renaming
- **Variables:** Normalized to `snake_case` (`$userAccount` $\rightarrow$ `$user_account`).
  - **Preserved Variables:** `$this` and procedural PHP superglobals (`$_GET`, `$_POST`, `$_SERVER`, `$_ENV`, `$_FILES`, `$_COOKIE`, `$_SESSION`, `$_REQUEST`, `$GLOBALS`).
- **Classes, Interfaces, Traits, Enums:** Normalized to `PascalCase` (`class order_item` $\rightarrow$ `class OrderItem`).
  - All references are updated atomically: `new`, `extends`, `implements`, `use`, `instanceof`, `catch`, return types, parameter types, and static method calls (`OrderItem::create()`).
- **Functions & Methods:** Normalized to `camelCase` (`function calculate_total()` $\rightarrow$ `function calculateTotal()`).
  - **Magic Methods Preserved:** Any method starting with `__` (e.g. `__construct`, `__destruct`, `__toString`) is preserved unchanged.
  - **Test Function Exception:** Any function or method whose name begins with `test` (case-insensitive) is normalized to `snake_case` (`function testUserLogin()` $\rightarrow$ `function test_user_login()`).
- **`--no-case-change` Option:** Disables identifier casing normalization while leaving formatting, autotyping, and typechecking fully operational.

#### 5. Parameter Order Enforcement & Auto-Fixing
Functions, methods, closures, and arrow functions are strictly required to declare required parameters before optional parameters:
- **Auto-Fix Mode (`rhp run lint` / `--fix`):** Automatically reorders parameter signatures so all required parameters precede optional parameters (`function query($limit = 10, $sql)` $\rightarrow$ `function query($sql, $limit = 10)`), while preserving comments, variadics, and type hints.
- **Check Mode (`rhp run lint --check`):** Reports diagnostic code `required-param-after-optional` (`RHP0230`) if an optional parameter is followed by a required parameter.

#### 6. CLI Flags & Carthage Mago JSON Schema
```bash
rhp run lint [PATH] [--check | --no-fix] [--no-case-change] [--fix]
```

When run in dry-run mode (`--check` / `--no-fix`), diagnostics are output in Carthage Mago-compatible JSON:
```json
{
  "status": "ok",
  "files_scanned": 10,
  "files_modified": 0,
  "total_issues": 1,
  "errors": 0,
  "warnings": 1,
  "issues": [
    {
      "level": "warning",
      "code": "casing/variable",
      "message": "Variable '$userProfile' should be snake_case: '$user_profile'",
      "file": "src/User.rhp",
      "line": 12,
      "column": 5,
      "span": {
        "start": 180,
        "end": 192
      }
    }
  ]
}
```

