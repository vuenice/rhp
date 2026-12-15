---
title: "Structs"
description: "Data-only fixed-shape value types in RHP: struct vs dict vs class, #prop contracts, copy-on-write with(), and JSON/dict conversion."
section: "Language Guide"
order: 15
keywords: ["struct", "dict", "class", "value type", "copy-on-write", "fromJson", "fromDict", "StructError", "#prop"]
---

# Structs (`struct`)

A `struct` in RHP is a **data-only, immutable value type** with fixed, compile-time-known fields.
It replaces PHP's `stdClass` and record-like associative arrays (`['id' => 1, 'name' => 'A']`).

**Core Rule:** `struct` = known shape, `dict` = unknown/runtime keys, `class` = behavior + identity.

---

## `struct` vs `dict` vs `class` Decision Table

| Feature | `struct` | `dict` | `class` |
| --- | --- | --- | --- |
| **Use case** | Fixed-schema data records, DTOs, JSON/DB rows | Dynamic key-value maps, runtime keys | Domain entities, services, stateful objects |
| **Keys / fields** | Fixed at compile time | Dynamic at runtime | Fixed properties |
| **Semantics** | Value (`Rc` + copy-on-write) | Reference (`Rc<RefCell<...>>`) | Reference (`Rc<RefCell<...>>`) |
| **Mutability** | Immutable; update via `$u->with('age' => 5)` | Mutable (`$d['k'] = v`) | Mutable or `readonly` |
| **Equality (`==`)** | Field-by-field structural equality | Key-by-key equality | Object identity |
| **Methods / inheritance** | Forbidden (`"struct cannot have behavior, use class."`) | Collection methods | Methods, constructors, traits, interfaces |
| **Access syntax** | `$u->name` only (`$u['name']` is a compile error) | `$d['name']` only (`$d->name` is a compile error) | `$c->name` |
| **Runtime lookup** | Direct compile-time slot index (`O(1)`, no string hash) | Hash/index map lookup | Property table |

---

## Defining a `struct`

```php
#prop age: u8
#prop tags: list<string>
struct UserRow {
    id: int,
    name: string,
    email: string?,
    note: any,
    age: int,
    tags: list,
}
```

- Trailing commas are allowed.
- Field type annotations are mandatory (`int`, `float`, `string`, `bool`, `list`, `dict`, `T?`, `any`, or another `struct`/`class` name).
- For sized numeric widths (`u8`, `i32`, `f32`) or generic element contracts (`list<string>`, `map<string, UserRow>`), attach `#prop` contracts above the `struct`.
- No methods, constructors, visibility modifiers, `shared`, `extends`, `implements`, or default field values in v1.

---

## Construction & Updates

```php
// 1. Struct literal
$u = UserRow {
    id: 1,
    name: "Alice",
    age: 30,
    tags: ["admin"],
};

// 2. Typed array literal (checked at compile time, compiled directly to NewStruct)
$u2: UserRow = [
    'id' => 2,
    'name' => 'Bob',
    'email' => null,
    'age' => 25,
    'tags' => [],
];

// 3. Copy-on-write update (leaves $u unchanged)
$u3 = $u->with('age' => 31);
```

- Missing or extra fields in a literal or typed array literal are **compile errors**.
- Omitting a field is valid **only** for `T?` or `any` fields (defaulting to `null`).
- Unknown field access (`$u->foo`), `[]` indexing (`$u['name']`), and direct mutation (`$u->age = 31`) are **compile errors**.

---

## Explicit Conversion (`fromDict`, `fromJson`, `toDict`, `toJson`)

Structs never implicitly coerce to or from `dict`:

```php
// Struct -> dict / JSON
$dict = $u->toDict();
$json = $u->toJson();

// dict / JSON -> Struct (throws StructError on validation failure)
try {
    $parsed = UserRow::fromJson($json);
    $fromMap = UserRow::fromDict($dict, true); // strict: true rejects unknown keys
} catch (StructError $e) {
    // $e->path (e.g. "tags[2]"), $e->expected, $e->actual, $e->message
}
```

- Missing keys are valid only for `T?` / `any` fields; `null` for a non-optional field throws `StructError`.
- Unknown keys are ignored by default and rejected when `strict` is `true`.
- `json_decode` continues returning `dict`/`list` as before.
