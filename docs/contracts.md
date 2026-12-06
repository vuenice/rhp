# RHP Contracts (`#param`, `#returns`, `#throws`, `#var`)

**Contracts** in RHP are compiler-enforced type refinements and exception declarations written as `#` directive lines immediately above functions, methods, interface methods, and local variable declarations.

Contracts are **not comments**—they are first-class syntax parsed into the AST for static verification, compiler optimization, formatting, and AI/LSP tooling (`rhp contracts <file>`).

---

## Directives

- `#param $var: <type>` — refines a function/method/interface parameter
- `#returns <type>` — refines a function/method/interface return type (`#returns void` for none)
- `#throws <none | Class>` — declares that no exception escapes (`none`) or names a `Throwable` class
- `#var $var: <type>` — refines a local variable declaration

## Type Grammar

Regular RHP code uses only base types (`int`, `float`, `string`, `bool`, `array`, class names, unions `|`, postfix `?`). Sized scalars (`u8..u64`, `i8..i64`, `f32`, `f64`) and generic containers (`list<T>`, `map<K, V>`) are valid **only** inside `#` contract directives.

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

## Rules

1. **Strict adjacency:** One directive per line, no `;` separators, no multi-line types, and no blank lines or comments between directives or between a contract and its target declaration.
2. **Refinement:** Every contract type must refine the base type in the target signature (`u8..u64`/`i8..i64` → `int`, `f32`/`f64` → `float`, `list<T>`/`map<K, V>` → `array`, subclass → class, union members → signature members).
3. **Parameter matching:** When a function/method contract exists, every parameter must have a `#param` directive in the exact same order with matching names.
4. **Return matching:** `#returns` must refine the signature return type and is required when a contract exists on a non-`void` function.
5. **Exception checking:** `#throws none` cannot be combined with other `#throws` lines. All named classes must exist and implement `Throwable`. `throw` statements and calls to `#throws`-contracted functions must be caught or declared.
6. **Interfaces:** Implementing method contracts must have contravariant/equal `#param`s, covariant/equal `#returns`, and a subset of `#throws`.
7. **Machine-readable output:** Run `rhp contracts <file>` to dump all parsed contracts and per-directive spans as JSON.
