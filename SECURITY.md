# Security Policy

## Supported Versions

RHP is currently in **Alpha (`0.2.x`)**. Security fixes are applied to the latest `main` branch and the most recent release tag.

| Version | Supported |
| :--- | :--- |
| `0.2.x` (latest) | :white_check_mark: |
| `< 0.2.0` | :x: |

---

## Scope

We treat security issues seriously across all RHP components:
* **Compiler & VM (`src/lexer`, `src/parser`, `src/ir`, `src/jit`, `src/vm`):** Memory safety bugs, sandbox/type-system bypasses, or crashes on untrusted input.
* **RHPM Runtime & HTTP Server (`src/runtime`):** Request smuggling, path traversal, privilege escalation, or cross-request state leaks.
* **Package Manager (`src/pkg`, `rhp audit`):** Lockfile verification bypasses, arbitrary file write during extraction, or dependency resolution spoofing.

---

## Reporting a Vulnerability

**Please do not report security vulnerabilities through public GitHub issues or Discord.**

Instead, please report them privately using one of the following methods:
1. **GitHub Security Advisories (Preferred):** Use the **Security → Advisories → Report a vulnerability** button on the [vuenice/rhp](https://github.com/vuenice/rhp/security/advisories) repository.
2. **Direct Maintainer Contact:** Reach out privately to the repository maintainers via GitHub if advisories are unavailable.

Please include:
* A clear description of the vulnerability and its potential impact.
* Minimal reproduction steps or a proof-of-concept `.rhp` script.
* The RHP version (`rhp --version`) and OS/architecture.

We aim to acknowledge reports within **48 hours** and coordinate a fix and disclosure timeline with you before public release.
