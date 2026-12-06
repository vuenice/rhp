# RHP Contracts (`#param`, `#returns`, `#throws`, `#var`) Specification & TODO

This document specifies **contracts** in **RHP**: strict, compiler-enforced type refinements and exception declarations written as `#` directive lines immediately above functions, methods, interface methods, and local variable declarations. Contracts are **not comments**—they are first-class syntax parsed into the AST for compiler optimization, static verification, linting, and AI-agent tooling.

---

## 1. Hard Rules & Syntax Decisions

1. **Where types live:**
   - **Regular code** uses only base types (`int`, `float`, `string`, `bool`, `array`, class names, unions `|`, postfix nullable `?`, etc.). Regular code must **never** contain sized scalars (`u8..u64`, `i8..i64`, `f32`, `f64`) or generic containers (`list<T>`, `map<K, V>`) or `<...>` syntax. Reject these in regular code with a clear error pointing to `#` contracts.
   - **Sized scalars & generic containers** are valid **only** inside `#` contract directives.
   - **No `type` alias keyword:** Do not add a `type` keyword or type-alias declarations.
2. **Existing RHP syntax preserved:**
   - Keep `rhp`'s current **colon syntax** for parameters and return types (`function compute($a: int, $b: array): float | array { }`). (`->` return syntax is deferred to a future change.)
   - Keep `#[ ... ]` attribute syntax (`Token::AttributeStart`) supported.
   - `#` is never a comment in `rhp` (only `//` and `/* */` / `/** */` are comments).
3. **Contract directives:**
   - `#param $var: <type>` (for functions, methods, interface methods)
   - `#returns <type>` (for functions, methods, interface methods; use `#returns void` for none)
   - `#throws <none | Class>` (for functions, methods, interface methods)
   - `#var $var: <type>` (for local variable declarations)
4. **Strict adjacency & formatting:**
   - One directive per line. No `;` separators, no multi-line types, no single-line combined form.
   - `#` (when not `#[`) followed by anything other than `param`, `returns`, `throws`, or `var` is a syntax error.
   - A blank line or comment between directive lines, or between the contract and its target declaration, is a syntax error (a contract cannot detach).
   - At most one contract per declaration.

### Grammar
```text
declaration := contract? ( function_decl | local_var_decl )
contract    := directive+
directive   := "#param" VAR ":" type NEWLINE
             | "#returns" type NEWLINE
             | "#throws" ( "none" | CLASS ) NEWLINE
             | "#var" VAR ":" type NEWLINE
type        := atom ( "|" atom )*
atom        := u8|u16|u32|u64|i8|i16|i32|i64|f32|f64
             | int|float|string|bool|null|void|CLASS
             | "list" "<" type ">"
             | "map" "<" type "," type ">"
```

Example:
```php
#param $a: u8
#param $b: list<map<string, u8 | null>>
#returns f64 | list<f64>
#throws ValidationException
#throws IoException
function compute($a: int, $b: array): float | array {
    #var $limit: u16
    $limit: int = 100;
}
```

---

## 2. Semantics & Validation Rules

All violations are **compile errors** (never warnings) naming **both** the contract line and the target signature/declaration line:

1. **Refinement rule:** Each contract type must be a subtype of the matching signature/variable type:
   - `int` → `u8..u64`, `i8..i64`, or `int`
   - `float` → `f32`, `f64`, or `float`
   - `array` → `list<T>` or `map<K, V>`
   - `class` → same class or a subclass
   - `union` → each contract member must refine some signature member
   - `string`, `bool` → themselves only
2. **Params:** When a function/method contract exists, every parameter must have exactly one `#param` in the same order with matching names. Missing, extra, or reordered `#param` is a compile error.
3. **Returns:** `#returns` must refine the signature return type. Required when a contract exists and the function returns a value (`#returns void` for none).
4. **Throws:**
   - `#throws none` promises no exception escapes (compiler may skip unwinding setup).
   - Omitting `#throws` means "unknown".
   - `none` cannot be combined with other `#throws` lines.
   - Every named class must exist and implement `Throwable`.
   - Statically verify `throw` statements and calls to functions whose contracts declare `#throws` (must be caught or declared).
5. **Local `#var`:** Must match the local variable name and refine its declared base type.
6. **Enforcement & Runtime Guards:** Where a contract cannot be proven statically, insert a runtime check at the function boundary / local assignment (always in debug builds; configurable in release builds).
7. **Interfaces:** Implementing method contracts must be compatible with the interface contract: params contravariant or equal, return covariant or equal, `#throws` a subset.

---

## 3. Implementation Deliverables & Checklist

### Phase 1: Lexer, Parser, Formatter & AST (`src/lexer/`, `src/parser/`, `src/ast/`, `src/lint/`)
- [ ] **Lexer (`src/lexer/token.rs`):**
  - Emit `#param`, `#returns`, `#throws`, `#var` as real tokens; keep `#[` (`AttributeStart`).
  - Keep `#` line comments removed; error on unknown `#<ident>` directives (e.g. `#parm`).
- [ ] **AST (`src/ast/`):**
  - Add first-class `Contract` node with per-directive `Span`s attached to `FunctionDecl`, `MethodDecl`, and local variable declarations.
- [ ] **Parser (`src/parser/`):**
  - Parse `Contract` immediately before functions, methods, interface methods, and local variable declarations; error on detached contracts (blank lines/comments between directives or before target) and duplicate contracts.
  - Reject sized scalars (`u8..f64`) and `<...>` generic syntax in regular code with an error pointing to `#` contracts.
- [ ] **Formatter (`src/lint/formatter.rs`):**
  - Format contracts into the one canonical form.

### Phase 2: Semantic Validation (`src/type_system/`)
- [ ] **Implement Rules 1–7:**
  - Subtype refinement checks for `#param`, `#returns`, `#var`.
  - Parameter count/order/name matching.
  - `#throws none` vs `Throwable` class existence & propagation checks.
  - Interface implementation contract variance checks (params contravariant/equal, returns covariant/equal, throws subset).
  - Precision diagnostics pointing to both contract line and signature line + violated rule name.

### Phase 3: Machine-Readable Output & Docs
- [ ] **JSON / AST Dump:** Expose parsed contracts in compiler JSON/AST output for LSP, linter, and AI agents.
- [ ] **Documentation:** Write a short "Contracts" doc page with examples.

### Phase 4: Code Generation & Tests (`src/ir/`, `src/jit/`, `tests/`)
- [ ] **Codegen / Runtime Guards:**
  - Insert boundary runtime checks where unprovable statically (debug always; release per config).
  - Unboxed scalar specialization from sized types, specialized container layouts for `list<T>` / `map<K, V>`, and skipped unwinding for `#throws none`.
- [ ] **Test Suite:**
  - Valid contracts (`#param`, `#returns`, `#throws`, `#var`, nested `list<map<...>>`, unions).
  - All error cases: bad refinement, missing/extra/reordered `#param`, detached contract, unknown directive, `<...>` / sized scalar in regular code, `#throws none` mixed with others, undeclared/uncaught throws, interface incompatibility.
