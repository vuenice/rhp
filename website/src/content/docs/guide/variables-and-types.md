---
title: "Variables and Types"
description: "Explore RHP's gradual type system, scalar primitives, native collection subtypes, and Copy-On-Write memory semantics."
section: "Language Guide"
order: 1
---

## Type System Strategy: Medium (Gradual Contracts)

RHP implements a **medium-strategy gradual type system**:

1. **Strict Signature Boundaries:** Function, method, and constructor signatures enforce explicit parameter and return types to ensure API predictability, compile-time safety, and IDE auto-completion.
2. **Dynamic Internal Inference:** Variable assignments inside function bodies are dynamically inferred and validated by the compiler, maintaining rapid developer ergonomics.
3. **No Implicit Type-Shifting:** Once a variable is declared with an explicit type signature (such as `int $x = 0;`), assigning an incompatible type throws a compile-time or runtime `VariableTypeMismatch` error.

---

## Scalar Primitives

All primitive type keywords are strictly lowercase:

| Type Keyword | Description | Native Rust Storage |
| :--- | :--- | :--- |
| `int` | Signed 64-bit integer | `i64` |
| `float` | IEEE-754 64-bit double precision float | `f64` |
| `string` | UTF-8 validated text string | `Rc<str>` |
| `byte` | Raw binary byte buffer (aliases: `bytes`) | `Rc<[u8]>` |
| `bool` | Boolean value (`true` or `false`) | `bool` |
| `void` | Absence of a return value (omitted from signatures) | Unit `()` |
| `mixed` | Permissive dynamic container | `PhpValue` |

> [!NOTE]
> **Void Return Type Omission:** Functions and methods that return nothing omit the return type annotation entirely (writing `: void` is a lint diagnostic and disallowed).


Capitalized scalar variants (such as `String` or `Integer`) are strictly rejected by the parser.

```php
$count: int = 42;
$pi: float = 3.14159;
$appName: string = "RHP Engine";
$header: byte = "GET / HTTP/1.1\r\n";
$isProduction: bool = true;

// Attempting incompatible reassignment fails:
// $count = "forty-two"; // Error: VariableTypeMismatch
```

### `string` vs. `byte`: Separate First-Class Types

In RHP, text strings and binary byte payloads are strictly separate, first-class types:

* **`string` (Text):** Guaranteed valid UTF-8 text invariant (Rust's model). Standard string interpolation (`"Hello $name"`), templating, and text manipulation methods operate on UTF-8 strings.
* **`byte` (Binary Buffers):** Represents raw byte sequences, network packets, image payloads, cryptographic keys, or non-UTF-8 encodings (such as Shift-JIS or raw binary). No implicit encoding assumptions.
* **Target-Typed Literal Assignment (No `b` Prefix Needed):** When a variable, parameter, or property is typed with `byte`, standard double-quoted or single-quoted string literals are contextually recognized as byte buffers:
  ```php
  // ✅ Contextual typing: "..." is automatically lowered to byte buffer without b prefix:
  byte $data = "GET / HTTP/1.1\r\nHost: example.com\r\n\r\n";
  byte $png = "\x89PNG\r\n\x1a\n";

  // Functional conversion and explicit b prefix are also valid:
  byte $explicit = b"binary payload";
  byte $converted = byte("binary data");
  ```

### Multiline Heredoc with Markdown Triple Backticks

RHP modernizes PHP's `<<<EOD` heredoc and nowdoc syntax into **markdown triple-backtick blocks** (```` ``` ````). You can optionally append an alphabetical syntax highlighting tag (such as `html`, `sql`, `json`, `graphql`, or `xml`):

```php
$user = "Alice";
$role = "Administrator";

string $query = """
    SELECT id, username, email
    FROM users
    WHERE role = '{$role}' AND status = 'active'
    ORDER BY created_at DESC
    """;

string $template = """
    <div class="user-card">
        <h2>Welcome, {$user}!</h2>
        <p>Annual Subscription: $150</p>
    </div>
    """;

string $pattern = `\d+\.\d+`;
```

`'` and `"` are the same string. Both process escapes and both interpolate `{$expr}`. The quote you pick only lets you avoid escaping the other one. A backtick is raw text, not a shell command: backslashes stay backslashes, and `{$expr}` is not evaluated. `"""` is the multiline form of a normal string. A backtick fence may span lines; use a longer run of backticks when the text itself contains backticks.

* **Tight curly interpolation:** `{$expr}` is evaluated. There is no space between `{` and `$`. `{ $expr }` stays literal so CSS and JSON are safe.
* **Literal dollars:** `$150` and `$name` stay text. Escape a brace with `\{` when you need the characters `{$name}`.
* **Closing indent:** When the closing `"""` or backtick fence sits on its own line, that line's indent is removed from every content line.

#### Shared Fluent Text API

Both `string` and `byte` share a unified text API for common slicing, inspection, and transformation operations without needing wrapper classes:

| Method | Return Type | Description |
| :--- | :--- | :--- |
| `length(): int` | `int` | Character count for `string`, byte length for `byte` |
| `size(): int`, `len(): int` | `int` | Length of the string or byte buffer |
| `slice(int $start, int? $end = null)` | `string` / `byte` | JavaScript `slice` semantics (exclusive `$end`, negative index from back) |
| `substr(int $start, int? $length = null)` | `string` / `byte` | PHP sugar mapping `$length` over `slice()` |
| `take(int $count)` | `string` / `byte` | Takes first `$count` characters or bytes |
| `takeLast(int $count)` | `string` / `byte` | Takes last `$count` characters or bytes |
| `contains(string $needle)` | `bool` | Checks if sequence contains needle |
| `startsWith(string $prefix)` | `bool` | Checks if sequence starts with prefix |
| `endsWith(string $suffix)` | `bool` | Checks if sequence ends with suffix |
| `indexOf(string $needle, int $offset = 0)` | `int?` | Returns 0-based first index, or `null` if not found |
| `lastIndexOf(string $needle, int $offset = 0)` | `int?` | Returns 0-based last index, or `null` if not found |
| `upperCase()` | `string` / `byte` | Full Unicode uppercase for `string`; ASCII uppercase for `byte` |
| `lowerCase()` | `string` / `byte` | Full Unicode lowercase for `string`; ASCII lowercase for `byte` |
| `countOccurrences(string $needle)` | `int` | Counts non-overlapping occurrences of needle |
| `split(string $delimiter = "")` | `list` | Splits by delimiter into a list of strings or bytes |
| `isEmpty(): bool` | `bool` | Checks if length is zero |

#### Slicing: `slice()` vs `substr()`

`slice($start, $end)` uses standard zero-based indexing with exclusive `$end`, identical to JavaScript `String.prototype.slice`:
```php
string $s = "Hello, world!";
$s->slice(0, 5);   // "Hello"
$s->slice(7);      // "world!"
$s->slice(-6, -1); // "world"

byte $b = "Hello, world!";
$b->slice(0, 5);   // byte("Hello")
$b->slice(-6, -1); // byte("world")
```

`substr($start, $length)` is sugar that delegates to `slice()`:
- `$length == null`: delegates to `slice($start)`
- `$length >= 0`: delegates to `slice($start, $start + $length)`
- `$length < 0`: delegates to `slice($start, $length)`

#### Byte-Specific Helpers & UTF-8 Conversions

Byte buffers provide direct conversion and inspection helpers:

```php
byte $b = "\x48\x65\x6c\x6c\x6f";

$b->toHex();          // "48656c6c6f"
$b->toBase64();       // "SGVsbG8="
$b->isValidUtf8();    // true
$b->metaData();       // ["size" => 5, "is_utf8" => true]

// Fallible UTF-8 conversion: throws InvalidEncodingException on invalid UTF-8
string $str = $b->toString();

// Explicit opt-in lossy conversion: replaces malformed bytes with U+FFFD ()
string $lossy = $b->toStringLossy();

// Legacy encoding transcoding (e.g. Shift-JIS to UTF-8 string)
string $decoded = $b->decode("Shift-JIS");
```

> [!NOTE]
> Text formatting methods like `trim()`, `slug()`, `camelCase()`, `pascalCase()`, `snakeCase()`, `replace()`, and `reverse()` require guaranteed UTF-8 and remain `string`-only. Calling them on a `byte` buffer throws a `TypeError`. Convert the byte buffer via `$b->toString()` first.
> Legacy aliases (`find`, `includes`, `starts_with`, `ends_with`, `upper`, `toUpper`, `lower`, `toLower`, `mbStrlen`, `mbSubstr`, `byteLength`) have been removed in favor of the canonical names above.

### String Quoting Strategies & Escaping

RHP provides versatile quoting strategies to simplify string handling, multi-line formatting, and template safety:

* **Nested Opposing Quotes:** Single quotes can enclose double quotes without escaping (`'Hello "world"'`), and double quotes can enclose single quotes (`"It's working!"`).
* **Escaped Quotes:** Backslash escapes `\'` and `\"` are supported inside single- and double-quoted strings.
* **Raw Backtick Strings:** A backtick fence is raw text, not a shell command. `\n` stays a backslash and the letter n. Windows paths, JSON, and regular expressions belong here.
* **Line Ending Normalization:** All newline variations (CRLF `\r\n`, LF `\n`, CR `\r`) are tracked by the lexer and normalized cleanly across platforms.

```php
string $single  = 'He said, "Hello"';
string $double  = "It's a great day";
string $escaped = "Line 1\nLine 2 with \"quotes\"";
string $rawPath = `C:\new_folder\test.txt`; // Literal backslashes preserved
```

---

## Variable Declarations (Colon Type Syntax)

RHP supports statically locked variable declarations using **colon type notation**:

```php
$x: int = 10;
$name: string = "Alice";
$rate: float = 0.05;
$isActive: bool = true;
$uninitialized: int; // Uninitialized typed declaration
```

> [!IMPORTANT]
> **Colon Type Syntax (`$x: int = 10;`, `function foo($x: string)`):**
> RHP supports colon type declarations (`$x: int = 10;` or `$x: int;`). Prefix type declarations (`int $x = 10;`) are strictly forbidden and trigger an informative compile-time parse error:
> ```text
> ParseError: Prefix type syntax 'int $x' is not supported. Use colon type syntax '$x: int' instead (e.g., '$x: int = ...;').
> ```
> This rule applies uniformly across local variables, class properties (`public $id: int = 1;`), and parameter lists (`function calc($id: int)`). Nullable types use postfix `?` exclusively (e.g., `$id: int?`, `$name: string?`), matching Kotlin and Swift. Prefix `?int` is rejected with a parse error directing to postfix notation.

### Variable Identifier Validation Rules

Variable identifiers must strictly adhere to lexical naming rules:
1. **Sigil (`$`) Requirement:** All variables must begin with a leading `$` sigil.
2. **Identifier Character Rules:** The character immediately following `$` must be an ASCII letter (`a-z`, `A-Z`) or underscore (`_`), followed by any combination of letters, digits (`0-9`), or underscores.
3. **Prohibited Patterns:**
   - Bare sigils (`$`) without an identifier name are rejected.
   - Variable-variables (`$$var`, `$$$name`) are strictly prohibited in RHP.
   - Variables starting with digits (`$0`, `$123`) are forbidden.

When an invalid variable name is detected, the lexer produces a clear diagnostic error:
```text
ParseError: Variable names must start with a letter or underscore, followed by alphanumeric characters (e.g., $varName).
```

```php
// ✅ Valid variable identifiers:
$count: int = 10;
$_temp: string = "cache";
$data_v2: float = 3.14;

// ❌ Invalid variable identifiers (trigger compile-time error):
// $$variable; // Error: Variable names must start with a letter or underscore...
// $0;         // Error: Variable names must start with a letter or underscore...
// $;          // Error: Variable names must start with a letter or underscore...
```

---

## Type Conversion & Casting (Functional Syntax)

Type conversions in RHP use function-style conversion syntax rather than C-style or PHP-style parenthesized casts:

```php
$raw = "42";

// Supported: functional type conversions
$count = int($raw);        // 42 (int)
$text  = string(123);      // "123" (string)
$pi    = float("3.14159"); // 3.14159 (float)
$flag  = bool(1);          // true (bool)
```

> [!WARNING]
> **C-Style / PHP-Style Casts (`(int)$x`) Are Not Supported:**
> Parenthesized type casting like `(int)$x`, `(string)$x`, `(float)$x`, or `(bool)$x` is rejected by the parser with a clear diagnostic:
> ```text
> ParseError: Type cast syntax '(int)' is not supported in RHP. Use functional conversion 'int(...)' instead (e.g. 'int($x)').
> ```
> This guarantees consistent, unambiguous expression parsing and aligns scalar casting with functional conversions.

---

## Native 64-Bit Storage: `int` (i64) and `float` (f64)

> [!IMPORTANT]
> **Native 64-Bit Arithmetic Lowered Directly to Rust:**
> In RHP, `int` is a signed 64-bit integer (`i64`) and `float` is an IEEE-754 64-bit double precision float (`f64`). Both are directly lowered down to bare-metal primitives and stored inline (unboxed) in bytecode registers (`PhpValue::Int(i64)` and `PhpValue::Float(f64)`). They incur **zero heap allocations** and run at hardware CPU speed.

```php
int   $count = 42;       // i64 internally
float $score = 9.99;     // f64 internally
int   $bigId = 9223372036854775807; // Full 64-bit signed integer
float $pi    = 3.141592653589793;   // Full 64-bit IEEE-754 precision
```

---

## `Int` and `Float` — Supporting Utility Facades (NOT Base Types)

`Int` and `Float` are **static utility facade classes** — they are *not* types or wrappers, and can never be instantiated with `new`. They provide utility methods for random generation, variadic comparisons, and string formatting.

| Item | Kind | Example |
| :--- | :--- | :--- |
| `int` | Primitive keyword (base datatype) | `int $x = 5;` |
| `float` | Primitive keyword (base datatype) | `float $y = 3.14;` |
| `Int` | Static utility facade (identifier) | `Int::random(1, 100)` |
| `Float` | Static utility facade (identifier) | `Float::compare($a, $b, 0.001)` |

```php
// ✅ Correct — use lowercase primitive keywords for types
int   $age    = 30;
float $amount = 99.95;

// ✅ Correct — use fluent instance methods on variables for formatting/conversions
string $formatted = $amount->toDecimal(2); // "99.95"
int    $absolute  = $age->abs();           // 30

// ✅ Correct — use static facades for non-instance utilities
int   $dice  = Int::random(1, 6);
float $ratio = Float::random(0.0, 1.0);

// ❌ Fatal Error — Int and Float cannot be instantiated
// $obj = new Int();
// => Fatal Error: Cannot instantiate static facade class 'Int'. Use static methods directly.
```

> [!CAUTION]
> Calling `new Int()`, `new Float()`, `new Arr()`, or `new Str()` always produces a **fatal compile-time error**. These are purely static facades.

---

## Fluent Instance Methods on Numeric Variables

Numeric variables support clean, immutable fluent methods for conversions, rounding, and formatting:

```php
// --- Integer methods ---
int $num = -15;
int    $absVal = $num->abs();       // 15
string $asStr  = $num->toString();  // "-15"
float  $asDec  = $num->toFloat();   // -15.0

// --- Float methods ---
float $price = 1234.5678;
string $fixed   = $price->toDecimal(2); // "1234.57"
float  $rounded = $price->round(2);     // 1234.57
float  $floored = $price->floor();      // 1234.0
float  $ceiled  = $price->ceil();       // 1235.0
int    $intVal  = $price->toInt();      // 1234
```

> [!NOTE]
> Member function chaining is rejected on direct numeric literals (`0->abs()`, `42->toString()`) and on a parenthesized literal (`(42)->abs()`). Use a variable or `int()` / `float()`, for example `int(42)->abs()`.

---

## Explicit Subtyped Collections (`list`, `dict`, `set`)

Instead of standard, ambiguous hash tables for every list or map, RHP provides specialized collection subtypes backed directly by Rust heap structures:

### 1. `list` (Sequential Lists)
Optimized for strictly sequential numerical indices and maximum CPU cache locality. Backed by contiguous Rust `Rc<RefCell<Vec<PhpValue>>>` with Copy-On-Write (COW) semantics.

* **CPU Cache Locality & Zero-Allocation Iteration:** During `for ($key, $val in $list)` iteration, the runtime uses a dedicated `ActiveIterator::List` stream that points directly to the underlying `Vec<PhpValue>` contiguous memory buffer with an internal cursor index. It streams elements without allocating intermediate key-value pair vectors or cloning keys.
* **Strict Sequential Indexing:** Supports numeric index reading (`$list[0]`), updating (`$list[1] = 999`), and sequential appending (`$list[] = $val`).
* **String Key Rejection:** Attempting to assign non-numeric string keys (such as `$list['name'] = 'val'`) is rejected with an `UndefinedIndex` error, preventing sequential lists from degrading into hash tables.
* **Inline Type Annotations:** Local variable declarations using `list $arr = [1, 2, 3];` are compiled directly into optimized Rust `Vec<PhpValue>` allocations under the hood.

```php
// Inline variable type annotation and sequential list initialization
list $numbers = [10, 20, 30, 40];

// Fluent higher-order transformations (pure & immutable)
list $doubled = $numbers
    ->map(fn($n) => $n * 2)
    ->filter(fn($n) => $n > 30);

print($doubled[0]); // 40

// Sequential operations
$doubled[] = 100;    // Standard in-place append
$doubled[1] = 999;   // Updates index 1
print($doubled->count()); // 4

// Attempting to assign a non-numeric string key throws an error:
// $doubled['invalid_key'] = 42; // Error: Undefined index or key 'invalid_key'
```

### Native Lowercase Collection Keywords & Inline Declarations

RHP aligns with PHP native conventions by using **strictly lowercase keywords** for collection types: `list`, `dict`, `set`, and `hashmap` (matching `array`, `string`, `int`, and `bool`).

This design provides two major advantages:
1. **PHP Native Alignment:** Avoids confusion with userland classes or external object models. Collection hints feel like first-class language primitives.
2. **Inline Variable Declarations:** Allows developers to declare and initialize statically typed collections in local scopes:
   ```php
   list $my_new_scoped_arr = [];
   dict $my_new_scoped_dict = [];
   ```

#### Compiler & Type Lowering Strategy
When RHP processes collection types, the lexer, parser, and IR lowerer collaborate through a three-stage lowering pipeline:
* **Token Recognition:** The lexer recognizes `list`, `dict`, `set`, and `hashmap` as dedicated built-in type keywords (`Token::TypeList`, `Token::TypeDict`, etc.), clearly separating them from user-defined class identifiers.
* **Native Rust Heap Allocations:** Local variable declarations or assignments like `list $my_arr = [];` allocate directly into high-performance native structures:
  $$\text{list } \$my\_arr = []; \quad \longrightarrow \quad \text{backed by contiguous } Vec<PhpValue>$$
  $$\text{dict } \$my\_dict = []; \quad \longrightarrow \quad \text{backed by } IndexMap$$
  $$\text{set } \$my\_set = []; \quad \longrightarrow \quad \text{backed by } HashSet$$
  $$\text{hashmap } \$my\_map = []; \quad \longrightarrow \quad \text{backed by } HashMap$$
* **Parameter Type Safety:** At function boundaries, type contracts enforce compile-time verification and runtime guards (`OpCode::AssertType`), ensuring only the correct high-performance Rust variant enters the function.


### 2. `dict` (Insertion-Ordered Maps)
String-keyed map retaining strict deterministic insertion order and amortized $O(1)$ lookups, updates, and removals. Backed directly by Rust's `Rc<RefCell<IndexMap<String, PhpValue>>>`.

* **Strict Insertion Ordering:** Unlike standard unordered hash tables, `dict` preserves exact key insertion order across all iterations, serializations, and mutations. Updating the value of an existing key preserves its original index slot.
* **Zero-Allocation Streaming Iteration:** `for ($key, $val in $dict)` drives an `ActiveIterator::Dict` that indexes directly into the underlying `IndexMap` via an internal cursor, eliminating intermediate vector allocations.
* **Laravel Collection Methods:** `dict` exposes the full suite of Laravel-style collection instance methods for fluent, functional data pipelines.

```php
dict $product = [
    'sku'      => 'PROD-100',
    'name'     => 'Ergonomic Desk',
    'price'    => 250,
    'discount' => 25,
    'tax'      => 15,
];

// 1. Fluent Inspection & Access
$name = $product->get('name');                   // 'Ergonomic Desk'
$stock = $product->get('stock', 0);               // Fallback default: 0
$hasSku = $product->has('sku');                   // true
$hasAny = $product->hasAny(['color', 'weight']); // false
list $keys = $product->keys();                   // ['sku', 'name', 'price', 'discount', 'tax']
list $values = $product->values();               // ['PROD-100', 'Ergonomic Desk', 250, 25, 15]

// 2. In-Place Mutations & Detachment (Copy-On-Write)
$product->put('in_stock', true);
$discount = $product->pull('discount', 0);        // 25 (removes 'discount' from $product)
$product->forget('tax');                          // Removes 'tax'

// 3. Higher-Order Transforms (Immutable Pipelines)
dict $prices = ['item1' => 10, 'item2' => 20];
dict $doubledPrices = $prices->map(fn($price, $key) => $price * 2); // ['item1' => 20, 'item2' => 40]

dict $inventory = ['a' => 10, 'b' => 5, 'c' => 25];
dict $filtered = $inventory->filter(fn($val, $k) => $val >= 10);    // ['a' => 10, 'c' => 25]
dict $rejected = $inventory->reject(fn($val, $k) => $val >= 10);    // ['b' => 5]

dict $coords = ['x' => 10, 'y' => 20, 'z' => 30];
int $sum = $coords->sum(); // 60
float $avg = $coords->avg(); // 20.0

// 4. Filtering, Flipping, Merging & JSON Serialization
dict $subset = $product->only(['sku', 'name']);
dict $without = $product->except(['sku']);
dict $roles = ['role' => 'admin'];
dict $flipped = $roles->flip(); // ['admin' => 'role']
dict $base = ['a' => 1];
dict $overlay = ['b' => 2, 'a' => 99];
dict $merged = $base->merge($overlay); // ['a' => 99, 'b' => 2]
string $json = $product->toJson(); // '{"sku":"PROD-100","name":"Ergonomic Desk",...}'

// 5. Zero-Allocation Streaming Iteration
for ($prop, $val in $product) {
    Sys::print("{}: {}", $prop, (string)$val);
}
```

### 3. `set` (Unique Sets)
Unique collection mapped directly to native Rust `HashSet<PhpValue>`. Automatically deduplicates values, provides guaranteed $O(1)$ set membership, and implements mathematical set algebra:

```php
set $tags = ['fast', 'rust', 'php', 'rust', 'backend', 'php'];

// 1. Automatic Deduplication
print($tags->count()); // 4 (unique: 'fast', 'rust', 'php', 'backend')

// 2. Element Insertion & Bracket Push Syntax
$tags->add('frontend'); // Appends 'frontend'; returns $tags
$tags[] = 'systems';    // Bracket push syntax (deduplicated automatically)

// 3. O(1) Membership Checking
bool $hasRust = $tags->contains('rust'); // true
bool $hasJava = $tags->has('java');       // false

// Bracket Indexing for Membership
bool $isMember = $tags['rust']; // true (bracket indexing checks set membership)
$tags['go'] = true;             // Inserts 'go' into set
$tags['go'] = false;            // Removes 'go' from set

// 4. Element Removal
bool $removed = $tags->remove('php'); // true (was present)
$tags->delete('nonexistent');         // false (alias for remove())

// 5. Mathematical Set Algebra
set $setA = [1, 2, 3, 4];
set $setB = [3, 4, 5, 6];

set $diff = $setA->diff($setB);            // Relative complement: {1, 2}
set $intersect = $setA->intersect($setB);  // Intersection: {3, 4}
set $union = $setA->union($setB);          // Set union: {1, 2, 3, 4, 5, 6}
set $diffArr = $setA->diff([2, 4]);        // Cross-collection algebra with plain array

// 6. Higher-Order Transforms & Reductions
set $nums = [1, 2, 3, 4, 5, 6];
set $evens = $nums->filter(fn($n) => $n % 2 == 0);      // {2, 4, 6}

set $doubled = $evens->map(fn($n) => $n * 10); // {20, 40, 60}
int $sum = $doubled->reduce(fn($acc, $n) => $acc + $n, 0); // 120

// 7. Streaming Iteration & Export
list $asList = $tags->all();               // Converts to sequential list
string $json = $tags->toJson();            // '["fast","rust",...]'

for ($tag in $tags) {
    // Visits each unique element exactly once
}
```

### 4. Collection Architecture Roadmap: `list`, `dict`, and `set`

To guarantee maximum CPU cache density, deterministic ordering, and SIMD/AES-accelerated lookups, RHP concentrates on three optimized collection primitives while deferring arbitrary `hashMap` and `tuple` structures:

* **`list`** $\to$ Contiguous `Rc<Vec<Value>>`: Sequential flat array indexed by integer `0..n`.
* **`dict`** $\to$ `Rc<IndexMap<Key, Value, ahash::RandomState>>`: Insertion-ordered dictionary keyed by strings or atoms, powered by AES-hardware accelerated `ahash`.
* **`set`** $\to$ `Rc<IndexSet<Key, ahash::RandomState>>`: Unique value set preserving insertion order with $O(1)$ set algebra.
* **`Rc<>` & Copy-On-Write (COW):** Collections use reference counting for zero-allocation parameter passing and assignment. Detachments and mutations only allocate or clone when shared (`Rc::strong_count > 1`).

> [!NOTE]
> **Why `tuple` and `hashMap` are on hold:**
> 1. **Zero Complex Key Overhead:** In web applications and APIs, associative keys are almost exclusively strings or integers. Avoiding universal complex keys (arrays or objects as keys) keeps hash routines free of expensive structural hashing and maintains high cache locality.
> 2. **Focused Ergonomics:** `list` and `dict` cover virtually all array use cases in modern PHP and Laravel applications without type confusion or multiple competing dictionary abstractions.

---

## Empty Arrays and Who Chooses the Collection

An untyped `$items = []` starts as `PhpValue::EmptyArray`. That value has no heap buffer. The first write promotes it:

| First write | Runtime value |
| :--- | :--- |
| `$items[] = $val` or `$items[0] = $val` | `list` (`Vec`) |
| `$items['name'] = $val` | `dict` (`IndexMap`) |
| `$items[999] = $val` or any other non-sequential key | `hashMap` |

If nothing is written, reads behave as both an empty list and an empty dict: `count($items) == 0`, `empty($items)` is true, `foreach` runs zero times, and an index read is `null`. Copying does not share the promotion: `$b = $a; $b[] = 1` leaves `$a` empty.

`rhp run lint` is mandatory and writes the collection type before the compiler runs. The compiler builds the collection named in the source (`list $items = []` lowers to `NewCollection` for a list). It does not inspect literal keys and decide `dict` or `hashMap` on its own. See [Linter and Static Typing](/docs/tooling/linter#2-array-classification-list-dict-hashmap-set-array).

## The Permissive `array` Parent Type vs. Explicit Subtypes

RHP achieves the best of both worlds: full backward compatibility for dynamic PHP codebases alongside Rust-grade performance and memory layout optimization.

### 1. Unified Parent Wrapper (`RhpType::Array`)
Under the hood, `RhpType::Array` serves as the **permissive parent datatype** for all collection variants (`list`, `dict`, and `set`):

| Syntax | Compiled Type | Underlying Rust Structure | Type Flexibility |
| :--- | :--- | :--- | :--- |
| `$arr = [];` | `RhpType::Array` until the linter writes a subtype | `PhpValue::EmptyArray` until the first write | **Dynamic:** First write promotes to list, dict, or hashMap |
| `array $arr = [];` | `RhpType::Array` | Unified collection parent | **Permissive:** Accepts any collection variant interchangeably |
| `list $arr = [];` | `CollectionSubtype::List` | Contiguous `Rc<Vec<Value>>` | **Strict:** Sequential integer-indexed lists only |
| `dict $arr = [];` | `CollectionSubtype::Dict` | `Rc<IndexMap<Key, Value, ahash::RandomState>>` | **Strict:** Insertion-ordered string-keyed dictionaries only |
| `set $arr = [];` | `CollectionSubtype::Set` | `Rc<IndexSet<Key, ahash::RandomState>>` | **Strict:** Unique value sets only |

### 2. Dynamic Typing via `PhpValue` & Flexible Reassignment
Local variables initialized without a strict type constraint (or declared with the permissive `array` type hint) store values dynamically in a unified `PhpValue` enum handle. 

Because they are not rigidly locked to a single data structure type for their entire lifetime, you can easily reassign `$arr` from a sequential list structure to a dictionary or map structure without throwing a type error:

```php
// Dynamic flexibility on untyped variables:
$arr = [1, 2, 3];            // Sequential list
$arr = ['name' => 'yogesh']; // Seamlessly reassigns to dictionary

// Permissive parent type hint for backward compatibility:
array $data = [1, 2, 3];
$data = ['name' => 'yogesh'];           // Allowed
$data = [10, 20];                       // Allowed
$data = ['env' => 'prod'];              // Allowed
```

### 3. Strict Type Bounds vs. Dynamic Variables
This dynamic flexibility applies to untyped variables and generic `array`-hinted variables. However, once a variable or parameter is explicitly type-hinted with a **strict collection subtype** (like `list $arr` or `dict $arr`) or a primitive scalar (like `int $x`), RHP enforces strict type boundaries and throws a Rust-style compile-time or runtime error on incompatible assignments:

```php
// 1. Strict List rejects string-keyed dictionaries:
list $numbers = [1, 2, 3];
// $numbers = ['name' => 'yogesh']; 
// Error: VariableTypeMismatch: Cannot assign value of type 'Dict' to typed variable '$numbers' of type 'List'

// 2. Strict Dict rejects sequential integer lists:
dict $user = ['name' => 'yogesh'];
// $user = [1, 2, 3];
// Error: VariableTypeMismatch: Cannot assign value of type 'List' to typed variable '$user' of type 'Dict'

// 3. Strict scalar primitives reject incompatible types:
int $x = 0;
// $x = 'hello'; 
// Error: VariableTypeMismatch: Cannot assign value of type 'string' to typed variable '$x' of type 'int'
```

---

## Immutable Helper Methods by Default

* **Immutability by Default:** Calling array and collection helper methods (such as `$my_array->sort()`, `$my_array->map()`, `$my_array->filter()`) **never mutates the original collection in place**.
* **Zero Hidden Side Effects:** Every transformation returns a brand-new collection instance, keeping data flows clean, predictable, and thread-safe.
* **Compile Error on Unused Results:** Discarding the return value of an immutable collection method (`$my_array->sort();` without capturing or assigning) is rejected by the compiler.
* **Linter Auto-Assignment:** The mandatory linter (`rhp run lint`) automatically detects unassigned collection transformations and rewrites them into self-assignments:
  ```php
  // BEFORE LINT:
  $my_array->sort();
  // AFTER LINT:
  $my_array = $my_array->sort();
  ```

```php
$original = [3, 1, 2];

// $sorted is a new sorted instance; $original remains [3, 1, 2]
$sorted = $original->sort();

print($original[0]); // 3 (untouched!)
print($sorted[0]);   // 1
```

### In-Place Mutations vs Reassignment

1. **Standard In-Place Append:** For sequential appending, standard PHP bracket syntax is used:
   ```php
   $nums[] = 42; // In-place append (O(1) with COW via ensure_list_mut)
   ```
2. **Collection Transformations via Reassignment:** If a developer wants to update a variable with the sorted or filtered collection:
   ```php
   $my_array = $my_array->sort();
   ```
   Under the hood, this leverages RHP's internal **Copy-On-Write (COW)** and pointer mechanics, making variable replacement lightning-fast without unnecessary memory duplication or garbage collection overhead.

---

## Copy-On-Write (COW) Semantics

To prevent unexpected side effects and eliminate unnecessary heap clones, collections and strings in RHP use Copy-On-Write (COW) semantics:

```php
list $original = [1, 2, 3];

// Shares the underlying buffer with zero memory copy (O(1) pointer reference)
list $copy = $original;

// Modifying $copy detaches it into a new buffer transparently
$copy[] = 4;

print($original->count()); // 3 (untouched)
print($copy->count());     // 4
```

---

## Undefined Variables, Missing Keys, and Null Semantics

RHP implements a deliberate hybrid strategy combining Rust-level compile-time guarantees with PHP's developer ergonomics:

### 1. First-Class `null` (No `None` Keyword)

RHP uses **`null`** as a first-class scalar value and type keyword (unlike Rust, which represents absence through `None` of the `Option<T>` enum). RHP does not have a separate `undefined` type or value.

### 2. Core Execution Invariants

* **Undefined Variables $\to$ Compile Error:**
  Reading an undeclared or uninitialized local variable is strictly rejected at compile time:
  ```php
  echo $x; // Compile Error: undefined variable $x
  ```
  Unlike PHP (which emits a runtime warning and evaluates to `null`), RHP ensures all variables are lexically defined before execution.

* **Missing Array / Collection Keys $\to$ Warning Evaluates to `null`:**
  Accessing a missing key or out-of-bounds offset on an array, list, or dictionary emits a runtime warning and evaluates safely to `null`:
  ```php
  $arr = ['a' => 1];
  echo $arr['b']; // Warning: Undefined array key "b" -> evaluates to null
  ```

* **Missing Struct Property $\to$ Structs Not Present in RHP:**
  The `struct` keyword is **not present in RHP**. Structured domain models are built using typed `class` declarations or native collection subtypes like `dict`. On class instances, accessing undeclared properties triggers a compile-time or runtime `UndefinedProperty` error.

* **Uninitialized Fields $\to$ Compile Error (Must Initialize at Creation):**
  Typed class properties cannot be left in an uninitialized state. All properties without default values must be initialized upon object creation (e.g., in `__construct`):
  ```php
  class User {
      public string $name; // typed, no default
  }

  $u = new User(); // Compile Error: field $name of class User must be initialized at creation
  ```
  If a property is allowed to be empty, declare it as explicitly nullable: `public string? $name = null;`.

### 3. Telling Missing Keys Apart from `null`

Because reading a missing key evaluates to `null`, you cannot distinguish "key does not exist" from "key exists with a `null` value" by value alone. Use explicit existence checks:

```php
$arr = ['a' => null];

isset($arr['a']);            // false (isset treats null as unset, identical to PHP)
array_key_exists('a', $arr); // true  (key exists, value is null)
array_key_exists('b', $arr); // false (key undefined)

// With native RHP dict collections:
dict $d = ['a' => null];
$d->has('a');                // true  (key exists)
$d->has('b');                // false (key undefined)
$d->get('a');                // null
```

### 4. Safe Access Operators (Work as in PHP)

RHP implements PHP's null-coalescing and nullsafe operators, which cleanly suppress missing-key warnings:

* **Safe Fallback (`??`):**
  ```php
  $v = $arr['b'] ?? 'default'; // Evaluates to 'default' (no warning emitted)
  ```
* **Safe Assign (`??=`):**
  ```php
  $arr['b'] ??= 'default'; // Assigns 'default' only if missing or null
  ```
* **Nullsafe Operator (`?->`):**
  ```php
  $name = $user?->profile?->name; // Evaluates safely to null if $user or $profile is null
  ```

### 5. Strategy Comparison Matrix

| Scenario | PHP | Rust | **RHP** |
| :--- | :--- | :--- | :--- |
| **Value representation** | `null` | `None` (`Option<T>`) | **`null`** |
| **Undefined variable** | Warning $\rightarrow$ evaluates to `null` | Compile Error | **Compile Error** |
| **Missing array/dict key** | Warning $\rightarrow$ evaluates to `null` | Returns `None` | **Warning $\rightarrow$ evaluates to `null`** |
| **Missing struct property** | Warning $\rightarrow$ evaluates to `null` | Compile Error | **N/A (Structs not present in RHP)** |
| **Uninitialized field** | Runtime `Error` when accessed | Compile Error | **Compile Error (must initialize at creation)** |
| **Safe fallback (`??`)** | `$arr['b'] ?? 'default'` | `.unwrap_or("default")` | **`$arr['b'] ?? 'default'`** |
| **Safe assign (`??=`)** | `$arr['b'] ??= 'default'` | `entry().or_insert()` | **`$arr['b'] ??= 'default'`** |
| **Existence check** | `array_key_exists('b', $arr)` | `map.contains_key("b")` | `array_key_exists('b', $arr)` / `$d->has('b')` |


