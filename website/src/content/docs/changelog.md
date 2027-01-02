---
title: "Changelog"
description: "Release history, version notes, and notable changes across RHP releases."
section: "Community"
order: 2
---

## Unreleased

- Continuous optimizations and performance benchmarks.

## v0.2.5-alpha.1 (January 2027)

The v0.2.5-alpha.1 release introduces ergonomic syntax modernizations, immutable `#const` contracts, `#let` scoping, and updated documentation:

### Highlights:
- **Language & Syntax Modernization:**
  - Switched member access to dot syntax (`.`) and return type annotations to `->` arrows.
  - Replaced `function` declarations with `fun`, unified closures under `fn`, and added `#let` scope support with `rhp migrate` updates.
  - Added the `#const` contract directive for immutable variable bindings.
- **Type System & Stability:**
  - Resolved unparameterized `array` type hints to `Array<Dynamic>` and fixed workspace type-system and heredoc/byte integration tests.
- **Website & Documentation:**
  - Added the Language Comparison page under Getting Started (covering PHP, Rade, OOP, Swoole, `#throws`, and Zero AI tooling).
  - Updated homepage performance benchmarks with latest 8-worker results.

## v0.2.4-alpha.1 (December 2026)

The v0.2.4-alpha.1 release delivers workspace crate modularization, runtime/VM/JIT optimizations, and container packaging:

### Highlights:
- **Runtime, VM & JIT Performance:**
  - Optimized JSON, HTTP headers, keep-alive cursor, fiber context, compute paths, and `DB::select` / fiber `DB::execute` with thin LTO.
  - Added `FxHashMap` / `ObjectPool` collections, `RequestArena`, hardened HTTP/1.1 reactor, and optimized JIT/VM enum & IR paths.
- **Type System & Workspace Architecture:**
  - Extracted `rhp-collections`, `rhp-diagnostic`, `rhp-lexer`, and `rhp-ast` workspace crates.
  - Improved type system inference for untyped closures (`Mixed` to `Dynamic`), `File`/`AFile` temp helpers, `UploadedFile` typing, and `LoggerChannel` method registration.
- **Packaging & Tooling:**
  - Added multi-stage `Dockerfile` and `.dockerignore`.

## v0.2.3-alpha.1 (December 2026)

The v0.2.3-alpha.1 release delivers thread-per-core HTTP/runtime performance, non-blocking DB pipelining, and telemetry configuration:

### Highlights:
- **Runtime & HTTP Performance:**
  - Thread-per-core HTTP server, lazy request context, zero-clone JSON, DB schema cache, and `mimalloc` allocator integration.
  - Non-blocking fiber suspension and pipelined ADB connection reuse on worker `LocalSet`.
- **Telemetry & Observability:**
  - Added `rhp.toml` `TelemetryMode` configuration and `/metrics` benchmark hook.
- **Website & Benchmarks:**
  - Updated homepage performance benchmarks comparing RHP, PHP-FPM, Node.js, and Bun.

## v0.2.2-alpha.1 (December 2026)

The v0.2.2-alpha.1 release focuses on agent-first tooling, server/JIT/database performance, and repository governance:

### Highlights:
- **Agent-First Compiler & Linter Features:**
  - Effect annotations (`#pure`, `#effects`) and pure closure verification.
  - `rhp inspect`, `rhp test`, and `rhp check --fix` workflows.
  - Canonical `->method()` and Facade lint enforcement, plus `/lint_errors/*.md`, `llms.txt`, and `llms-full.txt` documentation endpoints.
- **Server, JIT, and Database Performance:**
  - Precompiled `EngineState`, Arc-shared IR/`TypeHierarchy`, cached DI container, persistent worker VMs, Tokio Keep-Alive, cluster default, and `rhp fpm` FastCGI daemon.
  - Native PostgreSQL and SQLite drivers with statement caching and pipelining.
  - Telemetry fast-path and JIT optimizations for `ArrayPush`, `IterNext`, and `Arr::sort`.
- **Language & Migration Fixes:**
  - Truthiness and `empty()` semantics alignment; improved `rhp migrate` handling for docblocks/comments in parameter migration and snake_case promoted properties.
- **Governance & Release Channels:**
  - Added `LICENSE` (MIT), `CONTRIBUTING.md`, `RELEASE.md`, `SECURITY.md`, `CODE_OF_CONDUCT.md`, GitHub issue/PR templates, and an automated `nightly` release workflow.

## v0.2.0-alpha.1 (November 2026)

The v0.2.0-alpha.1 release delivers major performance, runtime, and ecosystem additions:

### Highlights:
- **Rune Type & Text/Byte Separation:**
  - First-class `rune` scalar type representing a 32-bit Unicode code point with `r'...'` literal syntax.
  - Native `Rune` facade with static methods (`Rune::from()`, `Rune::isAlpha()`, `Rune::isDigit()`, `Rune::toLower()`, `Rune::toUpper()`, `Rune::width()`).
  - Strict text vs byte separation with fluent `byte` string helpers and encoding conversions (UTF-8, Shift-JIS, EUC-JP, ISO-2022-JP).
- **Process Supervision & RHPM (PM2-Style):**
  - Enterprise-grade 3-tier runtime supervisor with worker process pooling, hot reloading, and cluster management.
  - CLI management commands: `rhp start`, `rhp stop`, `rhp restart`, `rhp status` (`rhp ps`), and `rhp logs`.
  - Corosensei stackful fibers and Tokio multi-worker thread coordination.
- **Package Manager & Scaffolding:**
  - Integrated package manager powered by `rhp.toml` manifests and lockfile verification.
  - Commands for `rhp add`, `rhp remove`, `rhp install`, `rhp update`, `rhp audit`, and `rhp init`.
  - Built-in security audits for external egress and safe/unsafe capability tracking.
- **Automated PHP Migration Toolchain:**
  - `rhp migrate` command to convert legacy PHP 8.x codebases to idiomatic RHP.
  - Rewrites strict equality (`===`, `!==` to `==`, `!=`), strips PHP opening tags and `declare` statements, reorders parameters (required before optional), and converts cURL to async HTTP calls.
- **Extended Standard Library & Facades:**
  - `Time`: Date and time handling facade.
  - `Crypt`, `Html`, and `Url`: Cryptographic hashing (AES-256, HMAC, MD5, SHA), HTML sanitization, and URL parsing helpers.
  - `Duration`: Ergonomic time unit math and conversions.
  - `Uniq`: UUID v4, UUID v7, and NanoID generation.
- **Observability & OpenTelemetry:**
  - Distributed tracing and metrics with standard OTLP JSON export over HTTP/gRPC.
  - Native span creation, baggages, and automatic HTTP request context propagation.

## v0.1.0-alpha (October 2026) - Initial Release

Welcome to the initial public release of RHP!

### Highlights:
- **Core Engine:**
  - Logos zero-copy DFA lexer with full support for PHP identifiers, superglobals, and keywords.
  - Custom Pratt expression parser supporting full operator precedence and symbol rewriting.
  - Development Mode (`rhp run dev`) featuring a direct tree-walking AST interpreter for sub-millisecond cold starts and hot reloading.
  - Production Mode (`rhp run build`) lowering AST into linear IR opcodes with Cranelift JIT execution on a multi-worker Tokio pool.
- **Native Facade Standard Library:**
  - `Arr`: Explicit subtyped collections (`list`, `dict`, `set`, `hashMap`) backed by Rust `Vec`, `IndexMap`, and `HashSet`.
  - `Str`: Binary-safe raw byte storage with 23-byte small string optimization (SSO) and UTF-8 safety checks.
  - `Future`: Tokio fiber concurrency with `Future::run`, `Future::all`, `Future::any`, and post-response `Future::defer`.
  - `Memory`: 100% GC-free deterministic destruction, bump request arena, and cycle prevention.
  - `Sys`: System intrinsics (`env`, `print`, `dd`, `version`).
- **Tooling:**
  - Integrated `rhp run lint` combining AST auto-formatting (4-space indent), casing normalization, automated variable type inference, and JSON diagnostic reporting.
- **Object Iteration & Laravel Compatibility:**
  - First-class support for iterating objects via `foreach ($obj as $v)` and `foreach ($obj as $k => $v)`.
  - Seamless execution of `IteratorAggregate` and step-by-step `Iterator` with re-entrant VM call frames.
  - Zero-cost vector unwrapping optimization for `ArrayIterator` wrapping native `list` or `dict`.
  - Plain object visible property iteration.
  - Native support for Laravel query results (`DBQuery::get()`), paginators (`LengthAwarePaginator`, `DBQuery::paginate()`), collections (`Collection`, `collect()`), and `iterable` / `Traversable` type contracts.
- **Documentation & Website:**
  - Modern marketing landing page and comprehensive documentation site built with Astro and Tailwind CSS.
