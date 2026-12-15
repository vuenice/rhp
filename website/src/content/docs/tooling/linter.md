---
title: "Linter and Static Typing"
description: "Static type checker, variable auto-typing, casing enforcement, and JSON diagnostics in RHP."
section: "Tooling"
order: 3
---

## Overview

The `rhp run lint` command combines static analysis, AST-guided code formatting, boundary type checking, and automated type inference into a unified developer tooling pipeline inspired by [Carthage Software Mago](https://github.com/carthage-software/mago):

```bash
rhp run lint [PATH] [OPTIONS]
```

By default, running `rhp run lint` executes in fix-and-report mode:
1. **PER-CS Code Formatting & Semicolon Splitting:** Enforces standard 4-space indentation, normalized brace positioning, parameter comma spacing, and separates statements ending with semicolons onto distinct lines while preserving comments, docblocks, and string literals verbatim.
2. **Automated Copy-by-Reference for Mutated Arrays:** Automatically updates function and method array parameters (`array`, `list`, `dict`, `hashMap`, `set`) to copy-by-reference (`&$param`) whenever the array is mutated inside the function, updating callers in the same file.
3. **Auto-Assignment of Collection Calls:** Automatically assigns pure, unassigned collection transformations (such as `$x->map();` and `$z->map();`) back to the target variable (`$x = $x->map();`, `$z = $z->map();`). The compiler emits an error if an immutable collection transformation's return value is left unused, and the linter automatically adds the self-assignment.
4. **Parameter Order Normalization (Required Before Optional):** Automatically reorganizes parameter signatures across functions, methods, closures, and arrow functions so required parameters precede optional ones.
5. **Automated Type Inference:** Writes `array`, `list`, `dict`, `set`, and `hashMap` on variables, class properties, parameters that have defaults, and function return types. The linter is mandatory, so the compiler uses the written type and does not choose a collection kind from the shape of an array literal.
6. **Casing Normalization:** Enforces uniform identifier naming conventions across variables, classes, and functions with built-in exceptions for PHP superglobals, object hooks, and test functions.
7. **Static Type Checking & Diagnostics:** Runs full static analysis and emits structured diagnostics in Carthage Mago-compatible JSON format. A C-style `for (init; cond; step)` is reported as warning **RHP0403** (`deprecated-c-style-for`): `C-style for (init; cond; step) loop will be deprecated in the future. Please use range or a for-in loop.`
8. **Indented for-in bracing:** `for $name in $users` followed by a more-indented next line is valid. The linter adds the parentheses and braces, producing `for ($name in $users) { ... }`. The body has to be on that next indented line. A same-line body is not accepted. C-style headers are not rewritten.
9. **Division Stored in Int Warning:** Emits a warning (`division-stored-in-int`): `"The division operation might result into float value instead of int."` whenever `/` or `/=` assigns into an `int`-typed variable. In RHP, division always produces a 64-bit float (`f64`). Use `int($a / $b)` to explicitly truncate the quotient to an integer without triggering the warning.
10. **Void Return Type Hint Omission:** Enforces that functions, closures, and methods that do not return a value must omit the return type hint entirely. Writing `: void` produces a linter diagnostic and `rhp migrate` automatically strips it.

---

## Command-Line Usage and Options

```bash
# Auto-format, infer types, normalize casing, and save changes to disk
rhp run lint

# Lint and auto-fix a specific file or directory
rhp run lint src/
rhp run lint app/Models/User.rhp

# Dry-run check: inspect code and report issues without modifying files on disk
rhp run lint src/ --check
# or
rhp run lint src/ --no-fix

# Auto-format and infer types while preserving existing identifier casing
rhp run lint src/ --no-case-change
```

### Options Reference

| Flag | Shorthand | Description | Default |
| :--- | :--- | :--- | :--- |
| `--check` | | Dry-run check mode; emits diagnostics in JSON without modifying files on disk | `false` |
| `--no-fix` | | Alias for `--check`; runs checks without applying automated fixes to disk | `false` |
| `--fix` | | Applies automated formatting, type inference, and casing changes to disk | `true` |
| `--no-case-change` | | Disables automated casing conversions and suppresses casing diagnostics | `false` |

---

## Code Formatting Invariants

The formatter operates on the AST and token stream, adhering to PER Coding Style (PER-CS 2.0) guidelines:

1. **4-Space Indentation:** All block levels, class definitions, function bodies, and array expressions are normalized to 4 spaces per nesting level. Tab characters (`\t`) are converted to spaces.
2. **Operator Spacing:** Binary operators (`+`, `-`, `*`, `/`, `==`, `!=`, `<`, `>`, `<=`, `>=`, `&&`, `||`, `=>`, `=`) receive single surrounding whitespace.
3. **Brace Normalization:** Opening braces for control structures and functions follow K&R / 1TBS convention, while class definitions adhere to PSR-12 styling.
4. **Verbatim Content Preservation:** String literals (single-quoted, double-quoted, heredoc/nowdoc) and comments (line comments `//`, block comments `/* ... */`, and docblocks `/** ... */`) are preserved verbatim with byte-exact precision.

---

## Automated Variable & Parameter Type Inference

When variables or function parameters are declared without explicit type annotations, `rhp run lint` inspects their initializer expressions and statically inserts the appropriate type annotation:

### 1. Scalar Primitives (`string`, `byte`, `int`, `float`, `bool`)

```php
// BEFORE LINTING:
$message = "Hello, RHP!";
$payload = b"raw packet";
$count = 42;
$ratio = 3.14159;
$is_active = true;

// AFTER 'rhp run lint':
string $message = "Hello, RHP!";
byte $payload = b"raw packet";
int $count = 42;
float $ratio = 3.14159;
bool $is_active = true;
```

Any initializers producing binary bytes (such as `b"..."`, byte-casting `byte(...)`, or string literals containing non-UTF-8 byte escapes `\x80..\xFF`) automatically receive the `byte` type annotation. Valid UTF-8 string initializers receive `string`.

### 2. Array Classification (`list`, `dict`, `hashMap`, `set`, `array`)

The linter owns collection classification. A bare array literal stays an `array` in the compiler. `list`, `dict`, `set`, and `hashMap` appear only when the linter (or the programmer) writes them.

When an array literal is initialized at declaration time, the linter inspects the element keys:

- **`list`:** Sequential integer-indexed elements or unkeyed arrays (`[1, 2, 3]`, `['apple', 'banana']`).
- **`dict`:** Non-empty arrays where all keys are string literals (`['name' => 'Alice', 'role' => 'admin']`).
- **`hashMap`:** Non-empty arrays where keys are integers, non-string scalars, or complex expressions (`[1 => 'first', 2 => 'second']`).
- **`set`:** Unique collections declared with `set` or unique elements. Append (`$items[] =`) always means a list.
- **`array`:** An empty `[]` whose later writes do not agree on one kind.

An empty `[]` is refined from the first write in the same scope:

- `$items[] = $val` or `$items[0] = $val` becomes `list`.
- `$items['name'] = $val` becomes `dict`.
- `$items[999] = $val`, or any other non-sequential key, becomes `hashMap`.
- A later write that conflicts with that first kind (a string key after a list write, or a dynamic key) stays `array`.

```php
// BEFORE LINTING:
$tags = ['php', 'rust', 'rhp'];
$user = ['id' => 'u1', 'active' => true];
$lookup = [100 => 'Pending', 200 => 'Success'];
set $unique = [1, 2, 2];
$buffer = [];
$buffer[] = 'first';

// AFTER 'rhp run lint':
list $tags = ['php', 'rust', 'rhp'];
dict $user = ['id' => 'u1', 'active' => true];
hashMap $lookup = [100 => 'Pending', 200 => 'Success'];
set $unique = [1, 2];
list $buffer = [];
$buffer[] = 'first';
```

### 3. Function & Method Parameter Defaults

Parameters declared with default literal values receive automatic type hints:

```php
// BEFORE LINTING:
function configure($timeout = 30, $name = 'default', $options = ['cache' => true]) {
    // ...
}

// AFTER 'rhp run lint':
function configure(int $timeout = 30, string $name = 'default', dict $options = ['cache' => true]) {
    // ...
}
```

An empty-array default is refined from writes in the function body, using the same first-write rules as variables. A parameter with no default is left untyped, and the linter still reports `missing-parameter-type`.

### 4. Return Types

When a function or method has no return type, the linter inserts one after the parameter list only when the function returns a value:

- Every path returns the same type: that type is written (`: list`, `: dict`, `: array`, `: int`, and so on).
- The body returns nothing: the return type stays omitted. Omission means void.
- Writing `: void` or `: Void` is an error: `no need to mention return type for void`. `rhp migrate` deletes that annotation.
- Returned expressions disagree, a path does not return, or the expression type is unknown: nothing is inserted, and `missing-return-type` stays.
- A non-void return type that is already written is left alone.
- `__construct` and `__destruct` get no return type. Writing `: void` on them is the same error.

```php
// BEFORE LINTING:
function tags() {
    return ['php', 'rust'];
}

function noop() {
}

function ping(): void {
}

// AFTER 'rhp run lint':
function tags(): list {
    return ['php', 'rust'];
}

function noop() {
}

// ping() is unchanged, and the linter reports:
// no need to mention return type for void
```

Assigning the result of a void function is a compile error and a lint error (`void-assignment`, `RHP0232`):

```php
function ping() {
}

ping();       // ok
$x = ping();  // Type Error: Cannot assign the result of void function 'ping'.
```

### 5. Class Property Defaults

Class properties with default values are automatically typed:

```php
// BEFORE LINTING:
class ServiceConfig {
    public $retries = 3;
    protected $endpoint = "https://api.internal";
    private $headers = ['Accept' => 'application/json'];
}

// AFTER 'rhp run lint':
class ServiceConfig {
    public int $retries = 3;
    protected string $endpoint = "https://api.internal";
    private dict $headers = ['Accept' => 'application/json'];
}
```

### 6. Preservation of User-Written Types & Ambiguity Handling

- **Existing Types Preserved:** If the developer already wrote an explicit type annotation (e.g. `int $count = "not an int";`), the linter **never overwrites** the author's declared type. Instead, the static type checker emits a type mismatch diagnostic for the developer to resolve.
- **Ambiguous or Dynamic Variables:** When a variable is initialized to a dynamic expression whose type cannot be statically resolved, or when a variable is reassigned to incompatible types within the same scope, the linter leaves the variable untyped without error ("whenever not possible, no issue").

---

## Automated Parameter Order Normalization (Required Before Optional)

RHP requires all **required parameters** (parameters without default values) to precede **optional parameters** (parameters with default values) across all functions, methods, closures, and arrow functions. Declaring an optional parameter before a required parameter creates ambiguous call-site contracts and is disallowed.

`rhp run lint` automatically detects non-conforming parameter lists and normalizes them:

```php
// BEFORE LINTING:
function queryDatabase(int $limit = 50, string $sql, int $timeout = 30) {
    // ...
}

class UserRepository {
    public function findUsers(bool $activeOnly = true, string $tenantId, int $max = 100) {
        // ...
    }
}

$filter = fn(int $step = 1, array $items) => $items;

// AFTER 'rhp run lint':
function queryDatabase(string $sql, int $limit = 50, int $timeout = 30) {
    // ...
}

class UserRepository {
    public function findUsers(string $tenantId, bool $activeOnly = true, int $max = 100) {
        // ...
    }
}

$filter = fn(array $items, int $step = 1) => $items;
```

### Invariants Preserved
- **Type Annotations & References:** Parameter types (`int`, `string`, `list`, etc.) and reference indicators (`&$var`) stay intact during reordering.
- **Relative Order Maintained:** Within each category (required parameters vs. optional parameters), original relative ordering is preserved. Variadic arguments (`...$rest`) always remain at the end.
- **Dry-Run Check Mode:** When run with `--check` or `--no-fix`, the linter emits a `required-param-after-optional` (`RHP0230`) diagnostic without touching disk files.

---

## Automated Copy-by-Reference for Mutated Arrays

In standard PHP and RHP, arrays, lists, and dictionaries are value types with copy-on-write semantics. If a function mutates an array parameter without an explicit reference symbol (`&`), only the local function frame's copy is modified, while the caller's array remains untouched.

To eliminate bugs caused by omitted references, the compiler gives an error if `&` is not present in a function parameter for mutated collection types. The linter (`rhp run lint`) automatically detects when an array parameter is mutated inside a function or method body and updates the parameter to **copy-by-reference** (`&$param`):

```php
// BEFORE LINTING:
function myFunction(array $x, list $y, dict $z) {
    $x->map();
    $z->map();
    $y[0] = 10;
}

// AFTER 'rhp run lint':
function myFunction(array &$x, list &$y, dict &$z)
{
    $x = $x->map();
    $z = $z->map();
    $y[0] = 10;
}
```

### What Counts as an Array Mutation?

The linter inspects the function AST for:
- **Subscript Writes & Appends:** `$x[$idx] = $val;`, `$y[] = $item;`, `$z['key'] = $val;`
- **Compound Assignment on Indices:** `$x[0] += 5;`, `$z['counter']++;`
- **Unset Statements:** `unset($x[0]);`, `unset($z['temp']);`
- **Mutating PHP Array Functions:** Passing the array to `array_push($x, ...)`, `array_pop($x)`, `sort($x)`, `asort($x)`, `shuffle($x)`, etc.
- **Pass-by-Reference Call Arguments:** Passing the array or an element as a reference to another function (`otherFunc(&$x)`).
- **In-Place Reassignments & Updates:** Assigning the result of collection transformations back to the variable (`$x = $x->map();`, `$z = $z->map();`).

### Call-Site Synchronization

Because RHP strictly enforces explicit reference passing at both declaration and call sites (`myFunction(&$arr)`), `rhp run lint` also scans caller invocations within the same file and adds `&` when variable arguments are passed to reference parameters:

```php
// BEFORE:
$my_list = [10, 20, 30];
myFunction($my_list, $records, $config);

// AFTER 'rhp run lint':
$my_list = [10, 20, 30];
myFunction(&$my_list, &$records, &$config);
```

Non-mutated arrays (read-only arrays) and scalar parameters (e.g. `int $count`) are preserved as value parameters.

---

## Auto-Assignment of Collection Calls

In RHP, collection helper methods (`$list->map()`, `$list->filter()`, `$dict->sort()`, etc.) are pure and immutable by design: they return a brand-new transformed collection without mutating the original receiver in place.

Calling an immutable collection method without capturing or assigning the return value is a compile error (`#[must_use]`). The linter automatically detects these unassigned statements and rewrites them into self-assignments (`$x = $x->map();`):

```php
// BEFORE LINTING (single line, unassigned):
$x->map();$z->map();

// AFTER 'rhp run lint':
$x = $x->map();
$z = $z->map();
```

### Supported Method Targets

1. **Direct Collection Variables (`$var->method()`):** Chained transformation methods on collection variables (`map`, `filter`, `reduce`, `sort`, `reverse`, `unique`, `chunk`, `flatten`, `concat`, `slice`, `take`, `skip`, etc.) are converted to `$var = $var->method();`.
2. **Chained Pipelines:** Method chains like `$z->map()->filter()` are assigned to `$z = $z->map()->filter();`.
3. **Preserves Existing Assignments:** If the statement is already assigned (`$out = $x->map();`), returned (`return $x->map();`), or used inside an expression/condition (`if ($x->map())`), it is left untouched.

### Formatting Side-Effects

As demonstrated in the example above:
- **Statement Semicolon Splitting:** Statements with semicolons sharing a line are split onto separate lines.
- **Parameter Spacing:** Function declarations normalize commas with single-space padding between parameters (`myFunction(array &$x, list &$y, dict &$z)`).

---

## Casing Normalization Rules

RHP enforces uniform, idiomatic naming conventions throughout the codebase. References across definitions and call sites are updated consistently:

| Identifier Category | Target Convention | Example Transformation | Preserved Exceptions |
| :--- | :--- | :--- | :--- |
| **Variables** | `snake_case` | `$userAccount` $\rightarrow$ `$user_account` | `$this`, superglobals (`$_GET`, `$_POST`, `$_SERVER`, etc.) |
| **Classes / Interfaces / Enums** | `PascalCase` | `class order_item` $\rightarrow$ `class OrderItem` | Built-in facades (`Arr`, `Str`, `Trace`, etc.) and native types |
| **Functions & Methods** | `camelCase` | `function process_order()` $\rightarrow$ `function processOrder()` | Object hooks (`__construct`, `__destruct`, `__forwardTo`, etc.) |
| **Test Functions** | `snake_case` | `function testUserLogin()` $\rightarrow$ `function test_user_login()` | Any function/method whose name begins with `test` |

### Consistent Identifier References

When a class, function, or variable is renamed to match convention, `rhp run lint` updates all corresponding references:
- Class instantiations (`new user_profile()` $\rightarrow$ `new UserProfile()`)
- Inheritance and interface implementation (`extends base_model` $\rightarrow$ `extends BaseModel`)
- Trait imports (`use json_serializable;` $\rightarrow$ `use JsonSerializable;`)
- Static method invocations (`auth_manager::check()` $\rightarrow$ `AuthManager::check()`)
- Type hints, `instanceof` checks, and `catch` clauses

### Disabling Casing Changes

If working with legacy code or third-party APIs where naming conventions must not be altered, pass `--no-case-change`:

```bash
rhp run lint src/ --no-case-change
```

---

## Deprecated & Unsupported Superglobals Diagnostics

Direct usage of procedural PHP superglobals (`$_GET`, `$_POST`, `$_ENV`, `$_FILES`, `$_SESSION`, `$_COOKIE`, `$GLOBALS`) is flagged with actionable warnings recommending modern static facades and helper functions:

```json
{
  "level": "warning",
  "code": "deprecated-superglobal",
  "message": "Direct use of '$_GET' is discouraged in RHP. Use 'Request::get()' instead.",
  "file": "src/Http/Controller.rhp",
  "line": 15,
  "column": 12,
  "span": {
    "start": 320,
    "end": 326
  }
}
```

Recommended replacements against each helper class:
- **`env()`**: `$_ENV` is not supported &mdash; `$_ENV['KEY']` $\rightarrow$ `env('KEY')` / `Sys::env('KEY')`
- **`File::fromRequest()`**: `$_FILES` is not supported &mdash; `$_FILES['upload']` $\rightarrow$ `File::fromRequest('upload')`
- **`Session::get()`**: `$_SESSION` is not supported &mdash; `$_SESSION['user_id']` $\rightarrow$ `Session::get('user_id')`
- **`Cookie::get()`**: `$_COOKIE` is not supported &mdash; `$_COOKIE['session_token']` $\rightarrow$ `Cookie::get('session_token')`
- **`Glob::`**: `$GLOBALS` is also not supported &mdash; `$GLOBALS['key']` $\rightarrow$ `Glob::` helpers or `global $key;`
- **`Request::get()`**: `$_GET['key']` / `$_POST['action']` $\rightarrow$ `Request::get('key')`

---

## Machine-Readable JSON Output

In CI/CD pipelines, pre-commit hooks, and IDE integrations, run `rhp run lint` with `--check` or `--no-fix` to output machine-readable JSON matching the Carthage Mago diagnostics format:

```bash
rhp run lint src/ --check
```

### JSON Output Schema

```json
{
  "status": "ok",
  "files_scanned": 12,
  "files_modified": 0,
  "total_issues": 2,
  "errors": 0,
  "warnings": 2,
  "issues": [
    {
      "level": "warning",
      "code": "casing/variable",
      "message": "Variable '$userAccount' should be snake_case: '$user_account'",
      "file": "src/Models/User.rhp",
      "line": 8,
      "column": 9,
      "span": {
        "start": 142,
        "end": 154
      }
    },
    {
      "level": "warning",
      "code": "deprecated-superglobal",
      "message": "Direct use of '$_POST' is discouraged in RHP. Use 'Request::get()' instead.",
      "file": "src/Controllers/AuthController.rhp",
      "line": 24,
      "column": 18,
      "span": {
        "start": 612,
        "end": 619
      }
    }
  ]
}
```

### CI/CD Integration Example

```yaml
# GitHub Actions Workflow
name: Lint & Typecheck
on: [push, pull_request]

jobs:
  lint:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - name: Run RHP Linter
        run: |
          rhp run lint src/ --check
```

