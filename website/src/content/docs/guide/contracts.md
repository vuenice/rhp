---
title: "Contracts"
description: "Compiler-enforced type refinements and exception declarations (#param, #returns, #throws, #var) for static verification, optimization, and tooling."
section: "Language Guide"
order: 5
---

**Contracts** in RHP are compiler-enforced type refinements and exception declarations written as `#` directive lines immediately above functions, methods, interface methods, and local variable declarations.

Contracts are **not comments**—they are first-class syntax parsed directly into the AST for static verification, runtime boundary guards, JIT/IR optimization, formatting, and AI/LSP tooling.

> [!NOTE]
> In RHP, `#` is never a comment (use `//` or `/* ... */` for comments). Any `#` other than `#[...]` attributes or `#param`, `#returns`, `#throws`, `#var` is a compile-time syntax error.

---

## Where Types Live

RHP separates **runtime base types** in regular code from **refined contract types** in `#` directives:

- **Regular code** uses only base types: `int` (`i64`), `float` (`f64`), `string`, `bool`, `array` (default `hashMap`), `list`, `dict`, `set`, `hashMap`, class names, unions (`|`), and postfix nullable (`?`). Regular code must **never** contain sized scalars (`u8..u64`, `i8..i64`, `f32`, `f64`) or `<...>` generic syntax.
- **Sized scalars and generic containers** (`list<T>`, `map<K, V>`) are valid **only** inside `#` contract directives.

```php
#param $a: u8
#param $b: list<map<string, u8 | null>>
#returns f64 | list<f64>
#throws ValidationException
#throws IoException
function compute($a: int, $b: array): float | array {
    #var $limit: u16
    $limit: int = 100;
    return 1.5;
}
```

---

## Contract Directives

| Directive | Target | Purpose |
| :--- | :--- | :--- |
| `#param $var: <type>` | Function, method, interface method | Refines the type of a parameter |
| `#returns <type>` | Function, method, interface method | Refines the return type (`#returns void` for none) |
| `#throws <none \| Class>` | Function, method, interface method | Declares `#throws none` or a `Throwable` exception class |
| `#var $var: <type>` | Local variable declaration | Refines the declared base type of a local variable |

### Type Grammar

```text
declaration := contract? ( function_decl | local_var_decl )
contract    := directive+
directive   := "#param" VAR ":" type NEWLINE
             | "#returns" type NEWLINE
             | "#throws" ( "none" | CLASS ) NEWLINE
             | "#var" VAR ":" type NEWLINE
type        := atom ( "|" atom )*
atom        := u8|u16|u32|u64|i8|i16|i32|i64|f32|f64
             | int|float|string|bool|null|void|array|CLASS
             | "list" "<" type ">"
             | "map" "<" type "," type ">"
```

---

## Strict Adjacency & Formatting

Contracts follow strict layout rules so they never silently detach from their target declaration:

1. **One directive per line:** No `;` separators, no multi-line types, and no combining multiple directives on a single line.
2. **No detaching:** A blank line or comment between directive lines, or between the contract and its target declaration, is a compile-time syntax error.
3. **At most one contract per declaration:** Duplicate `#returns` or `#var` directives, or mixing `#var` with function directives, are rejected.
4. **Unknown directives:** `#` (when not `#[...]`) followed by anything other than `param`, `returns`, `throws`, or `var` (e.g. `#parm` or `# comment`) is a syntax error.

Running `rhp lint` automatically formats contract directives into their canonical spacing:

```php
#param $a: u8
#param $b: list<map<string, u8 | null>>
#returns f64 | list<f64>
#throws none
function compute($a: int, $b: array): float | array {
    #var $limit: u16
    $limit: int = 100;
    return 1.5;
}
```

---

## Semantic Validation Rules

All contract violations are **compile errors** reporting both the contract line and the target signature/declaration line:

### 1. Refinement Rule
Every contract type must be a subtype of the matching signature or variable base type:

- `int` → `u8`, `u16`, `u32`, `u64`, `i8`, `i16`, `i32`, `i64`, or `int`
- `float` → `f32`, `f64`, or `float`
- `array` → `list<T>`, `map<K, V>`, or `array` (and `list` → `list<T>`, `dict`/`hashMap` → `map<K, V>`, `set` → `list<T>`)
- `class` → same class or a subclass
- `union` (`A | B`) → each contract member must refine some signature member
- `string`, `bool`, `null`, `void` → themselves only

### 2. Parameter Matching
When a function or method has a contract, **every** parameter in the signature must have a matching `#param` directive in the **exact same order** with matching variable names. Missing, extra, or reordered `#param` directives are compile errors.

### 3. Return Matching
`#returns` must refine the signature return type. It is required whenever a contract is attached to a function or method that returns a value (use `#returns void` for `void` functions).

### 4. Exception Checking (`#throws`)
- `#throws none` promises that no exception escapes the function.
- Omitting `#throws` means the exception behavior is **unknown**.
- `none` cannot be combined with other `#throws` lines.
- Every named class in `#throws` must exist and implement `Throwable`.
- Inside a function declaring `#throws`, any `throw` statement or call to another `#throws`-contracted function must be either caught by an enclosing `try { ... } catch (...)` block or covered by the caller's `#throws` declarations.

```php
class AppException extends Exception {}

#param $x: i32
#returns u32
#throws AppException
function parsePositive($x: int): int {
    if ($x < 0) {
        throw new AppException("negative");
    }
    return $x;
}

#param $x: i32
#returns u32
#throws none
function parseOrZero($x: int): int {
    try {
        return parsePositive($x);
    } catch (AppException $e) {
        return 0;
    }
}
```

### 5. Local `#var` Contracts
`#var $name: <type>` must match the immediately following typed variable declaration's name and refine its declared base type. Constant out-of-range initializers (such as `$x: int = 300;` under `#var $x: u8`) are caught at compile time.

### 6. Interface Contract Variance
When a class implements an interface method that has a contract, the implementing method must declare a compatible contract:

- **Parameters:** Contravariant or equal (`interface_param <: impl_param`)
- **Return type:** Covariant or equal (`impl_return <: interface_return`)
- **Exceptions:** `#throws` must be a subset of the interface's `#throws` (`#throws none` is the empty subset and satisfies any `#throws` declaration)

```php
interface Storage {
    #param $id: u8
    #returns int
    #throws IoException
    public function load($id: int): int;
}

class MemoryStorage implements Storage {
    #param $id: u16
    #returns u8
    #throws none
    public function load($id: int): int {
        return 1;
    }
}
```

---

## Runtime Guards & Tooling

- **Runtime boundary guards:** Where a contract cannot be proven statically (for example, `u8` bounds on a dynamic `int` argument), the compiler emits runtime contract guards (`AssertContract`) at function boundaries and `#var` declarations—always enabled in debug builds and configurable in release builds.
- **Unwinding elision:** Functions declaring `#throws none` are marked `no_unwind` in IR/JIT lowering.
- **Machine-readable JSON output:** Run `rhp contracts <file>` to dump all parsed contracts and per-directive source spans as JSON for LSP servers, linters, and AI coding agents:

```bash
rhp contracts app.rhp
rhp check app.rhp --json
```
