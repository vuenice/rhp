---
title: "Keywords Reference"
description: "Exhaustive index of all reserved words, contextual keywords, and modifiers in RHP."
section: "Reference"
order: 3
---

## Reserved Keywords

The following identifiers are reserved language keywords and cannot be used as standalone function or class names:

```text
abstract    as          async       break       case        catch
class       const       continue    default     defer       do
else        elseif      enum        extends     final       finally
fn          for         foreach     function    if          implements
insteadof   interface   import      macro       match       namespace
new         private     protected   public      readonly    return
shared      static      switch      throw       trait       try
use         while       yield
```

---

## Keyword-as-Method-Name Resolution

Keywords such as `match`, `default`, `from`, `for`, `class`, `new`, `static`, and `clone` are reserved as strict language keywords primarily at **statement-start** contexts:

* **Object Accessor Resolution:** When any keyword follows an object accessor (`->`, `?->`) or scope resolution operator (`::`), the parser lookahead stage contextually re-classifies the token as an identifier method or property name.
* **Static Facade Disambiguation:** When an operation requires explicit disambiguation, RHP provides the built-in `Glob` static facade (e.g. `Glob::getClass($obj)`, `Glob::match($pattern, $subject)`).

```php
// Valid: Keywords invoked as method or property accessors
$obj->match();
$obj->default();
$obj->from();
$obj->for();
$obj->class;
$obj->new();
$obj->static();
$obj->clone();

// Disambiguation via static facade
Glob::getClass($obj);
Glob::match('/^[a-z]+$/', $input);
```

---

## Type Keywords

The following primitive and collection subtype keywords are reserved for type annotations:

```text
int         float       string      bool        void        mixed
array       list        dict        set         hashmap     map
callable    iterable    object      never       null
```

### Strict Case-Sensitivity & Forbidden Aliases

RHP enforces strict case-sensitivity for literals and primitive types to maintain compiler performance and eliminate ambiguity:
* **Strictly Valid Literals (Lowercase Only):** `true`, `false`, `null`. Capitalized variants (`TRUE`, `FALSE`, `NULL`) are rejected as unknown identifiers.
* **Strictly Valid Primitives (Lowercase Only):** `string`, `bool`, `int`, `float`.
* **Rejected Aliases:** Capitalized variants (`String`, `Boolean`, `Integer`) and legacy PHP aliases (`boolean`, `integer`) are rejected by the type checker.

```php
// Valid: strictly lowercase primitives
int $count = 42;
string $name = "Alice";
bool $flag = true;
$emptyVal = null;

// Rejected by type checker:
// String $a;   // Error: Invalid primitive type 'String'
// Boolean $b;  // Error: Invalid primitive type 'Boolean'
// integer $c;  // Error: Invalid primitive type 'integer'
```

### Collection & Type Boundary Rules

| Type Category | Keywords | Behavioral Contract |
| :--- | :--- | :--- |
| **Permissive Parent Collection** | `array` | Backward-compatible parent collection type. Accepts `list`, `dict`, `set`, and `hashmap` interchangeably in variable declarations (`array $arr = []`), function parameter hints (`array $items`), and return hints (`: array`). |
| **Strict Collection Subtypes** | `list`, `dict`, `set`, `hashmap`, `map` | Enforces strict compile-time and runtime boundaries. Incompatible assignments (e.g. assigning a dictionary to `list $arr` or scalar to `set $s`) throw a `VariableTypeMismatch` error. |
| **Strict Scalar Primitives** | `int`, `float`, `string`, `bool` | Enforces strict Rust-style type boundaries without implicit type-shifting (`int $x = 0; $x = 'hello';` throws a type error). Must be strictly lowercase. |
| **Special Types** | `void`, `never`, `mixed`, `callable`, `iterable`, `object`, `null` | Boundary control, dynamic escape hatches, and function return contracts. |

### Default Numeric Storage

> [!IMPORTANT]
> **Native 64-Bit Storage:**
> In RHP, `int` is a signed 64-bit integer (`i64`) and `float` is an IEEE-754 64-bit double precision float (`f64`). Both are directly lowered down to bare-metal primitives and stored inline without boxing.

| Primitive | Native Rust Storage | Notes |
| :--- | :--- | :--- |
| `int` | `i64` | Signed 64-bit integer (−9.22e18 to 9.22e18) |
| `float` | `f64` | 64-bit IEEE-754 double precision float |

### `Int` and `Float` — Utility Facade Identifiers (Not Type Keywords)

`Int` and `Float` (capitalized) are **static utility facade class identifiers**, not type keywords. They cannot be used as type annotations and cannot be instantiated with `new`:

```php
// ✅ Valid — lowercase type keyword annotations
function calc(int $a, float $b): float { ... }

// ✅ Valid — capitalized facade static utility calls
int $dice = Int::random(1, 6);
bool $match = Float::compare(1.0001, 1.0002, 0.001);

// ❌ ParseError — Int/Float cannot be used as type annotations
// function broken(Int $a): Float { ... }

// ❌ Fatal Error — Int/Float cannot be instantiated
// $x = new Int();
```

---

## Magic Constants

RHP supports standard PHP magic constants with **case-insensitive lexing** and **zero runtime overhead**. During parsing, the Pratt parser lowers them directly into compile-time integer and string literals (`ExprKind::Literal`), statically resolving active lexical and scope stacks without incurring performance penalties at runtime.

| Constant | Type | Description |
| :--- | :--- | :--- |
| `__LINE__` | `int` | Current 1-based line number in the source file. |
| `__FILE__` | `string` | Full canonical file path of the current script. |
| `__DIR__` | `string` | Directory of the current script (parent of `__FILE__`). |
| `__FUNCTION__` | `string` | Name of the active function/method (or `"{closure}"` inside anonymous functions / arrow closures, or `""` in global scope). |
| `__CLASS__` | `string` | Fully qualified class or enum name including namespace (e.g. `App\Services\Worker`), or `""` if outside class context. |
| `__METHOD__` | `string` | Method name including class FQN (e.g. `App\Services\Worker::handle`), function name for standalone functions, or `""` in global scope. |
| `__TRAIT__` | `string` | Fully qualified trait name, or `""` if outside trait context. |
| `__NAMESPACE__` | `string` | Current namespace name (e.g. `App\Services`), or `""` if in global scope. |

### Case-Insensitivity & Usage Example

All magic constants can be written in uppercase, lowercase, or mixed case (`__LINE__`, `__line__`, `__DIR__`, `__dir__`, `__CLASS__`, `__class__`):

```php
namespace App\Services;

class Logger {
    public int $created_line = __LINE__;

    public function log(string $msg, int $line = __LINE__, string $file = __FILE__): void {
        print("[{$file}:{$line}] " + __METHOD__ + "() -> " + $msg);
    }
}

$logger = new Logger();
$logger->log("Server initialized");
// Outputs: [/var/www/app/Logger.rhp:7] App\Services\Logger::log() -> Server initialized
```

---

## Special Identifiers & Superglobals

| Identifier | Context | Status & Recommended Helper Class |
| :--- | :--- | :--- |
| `$this` | Class instances | Reference to current instance |
| `self` | Class scope | Reference to enclosing class definition |
| `parent` | Subclasses | Reference to parent class implementation |
| `$_SERVER` | Web requests | Server environment parameters dictionary |
| `$_GET` | Web query parameters | **Deprecated** &mdash; Use `Request::get()` instead |
| `$_POST` | HTTP request body | **Deprecated** &mdash; Use `Request::get()` instead |
| `$_ENV` | Environment variables | **Not Supported** &mdash; `$_ENV` is not supported; use `env()` or `Sys::env()` instead |
| `$_FILES` | Uploaded files | **Not Supported** &mdash; `$_FILES` is not supported; use `File::fromRequest()` instead |
| `$_SESSION` | Session data | **Not Supported** &mdash; `$_SESSION` is not supported; use `Session::get()` / `Session::set()` instead |
| `$_COOKIE` | HTTP cookies | **Not Supported** &mdash; `$_COOKIE` is not supported; use `Cookie::get()` / `Cookie::set()` instead |
| `$GLOBALS` | Global variables map | **Not Supported** &mdash; `$GLOBALS` is also not supported; use `Glob::` or `global $var;` instead |

> **Superglobals & Helper Class Support in RHP:**
> In RHP's concurrent, zero-bootstrap architecture, legacy mutable global variables are not supported or deprecated to guarantee thread safety and prevent cross-request memory leaks. Use the corresponding helper classes instead:
> - **`env()`**: `$_ENV` is not supported &mdash; use `env('KEY')` or `Sys::env('KEY')`.
> - **`File::fromRequest()`**: `$_FILES` is not supported &mdash; use `File::fromRequest('upload')`.
> - **`Session::get()`**: `$_SESSION` is not supported &mdash; use `Session::get('key')` / `Session::set('key', $val)`.
> - **`Cookie::get()`**: `$_COOKIE` is not supported &mdash; use `Cookie::get('token')` / `Cookie::set('name', $val)`.
> - **`Glob::`**: `$GLOBALS` is also not supported &mdash; use `Glob::` helpers or explicit `global $var;` declarations.
> 
> The `rhp run lint` command flags deprecated and unsupported superglobals with actionable diagnostics.

---

## Module & Native Import Keywords

| Keyword | Syntax Example | Description |
| :--- | :--- | :--- |
| `use` | `use App\Models\User;` or `use "./Cache.rs";` | Imports PHP/RHP namespaces, classes, or native `.rs` helper files |
| `import` | `import "./Cache.rs";` or `import Cache from "./Cache.rs";` | Direct import of native Rust `.rs` files as Tier 2 static facades |
| `as` | `import "./Log.rs" as CustomLogger;` | Aliases an imported class or native helper class identifier |

---


## Explicitly Disallowed Keywords: `await`

RHP deliberately rejects the **`await`** keyword to eliminate function coloring across codebases.

| Keyword | Status | Compiler Diagnostic | Recommended Alternative |
| :--- | :--- | :--- | :--- |
| `await` | **Rejected** (Compile Error) | *"The 'await' keyword is not supported in RHP. Use synchronous facades (File, DB, HTTP) to get results synchronously, or call '->wait()' on Future objects."* | Use synchronous facades (`File`, `DB`, `HTTP`) or call `$future->wait()` |

