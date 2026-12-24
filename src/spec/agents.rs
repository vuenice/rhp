//! Slim hybrid `AGENTS.md` generator and version staleness checker.

use std::fs;
use std::path::{Path, PathBuf};

/// Version stamp marker embedded in generated `AGENTS.md` files.
pub const VERSION_STAMP_PREFIX: &str = "<!-- rhp-spec-version:";
pub const VERSION_STAMP_SUFFIX: &str = "-->";

/// Information about a stale `AGENTS.md` file relative to the installed compiler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentsMdStaleness {
    pub path: PathBuf,
    pub stamped_version: String,
    pub current_version: String,
}

/// Generate the slim hybrid `AGENTS.md` (~15 lines) with version stamp,
/// live `rhp spec --agent` pointer, and non-negotiable rules.
pub fn generate_agents_md() -> String {
    let version = env!("CARGO_PKG_VERSION");
    format!(
        r#"<!-- rhp-spec-version: {version} -->
# RHP Agent Instructions

Before writing RHP code, run `rhp spec --agent`.

## Non-Negotiables
- **Mandatory types**: Declare explicit parameter and return types on all boundary functions/methods and typed class properties (`Type $prop`). Omit the return type for void functions (`: void` is rejected, `RHP0233`). Typed locals use `Type $var = expr;`.
- **Named arguments & dicts**: Named calls use string keys with `=>`, e.g. `connect('host' => 'localhost')` (`RHP0206`). Index `dict` with `$d['key']` or `$d->get('key')`, never `$d->key` (`RHP0228`).
- **Ownership & `shared class`**: No `&` pass-by-reference or `use (&$var)` (`RHP0220`, `RHP0224`). Use `Weak::to($this)` for cyclic links/closures (`RHP0225`, `RHP0226`). On `shared class`, instance properties must be `readonly`, static properties must be `readonly` or concurrency primitives, constructors cannot capture request-scoped services, and direct `new` is forbidden.
- **Unsupported PHP features**: No `ReflectionClass`/`ReflectionMethod` (only `Reflect::classExists`/`functionExists`), no `ob_start()`, no `curl_*` (use `HTTP::*`/`AHTTP::*`), no dynamic `include`/`require`/`eval`.
- **Canonical calls (Pillar A)**: Always prefer `->method()` on values (`$s->lowerCase()`, `$arr->map($fn)`). Use `string($name)->lowerCase()` when type conversion + copy is needed. When an operation is not a member method, use the static `Facade::method()` (`Json::encode`, `File::read`, `Math::abs`, `Time::now`, `Env::get`).
- **Effects & purity (Pillar D)**: Use `#pure` or `#effects(io, net, fs, db, env, state, proc)` on functions/methods. The compiler distinguishes pure closures (`fn($x) => $x + 1`) from impure closures and forbids impure calls/closures inside `#pure` contexts.
- **Verify (Pillar C)**: Run `rhp inspect --json` to map symbols/contracts, `rhp check --json [--fix]` to check/auto-patch, and `rhp test --json` to run colocated `test "name" {{ ... }}` blocks (`rhp explain <CODE>` for details).
"#,
        version = version
    )
}

/// Parse the `<!-- rhp-spec-version: X.Y.Z -->` stamp from an `AGENTS.md` file's contents.
pub fn parse_agents_md_version(content: &str) -> Option<String> {
    for line in content.lines().take(10) {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(VERSION_STAMP_PREFIX) {
            if let Some(ver) = rest.strip_suffix(VERSION_STAMP_SUFFIX) {
                let v = ver.trim();
                if !v.is_empty() {
                    return Some(v.to_string());
                }
            }
        }
    }
    None
}

/// Locate `AGENTS.md` relative to `target_path` (either `target_path/AGENTS.md`
/// if directory, `target_path.parent()/AGENTS.md` if file, or `./AGENTS.md`).
pub fn find_agents_md(target_path: &Path) -> Option<PathBuf> {
    let candidate = if target_path.is_dir() {
        target_path.join("AGENTS.md")
    } else if let Some(parent) = target_path.parent() {
        if parent.as_os_str().is_empty() {
            PathBuf::from("AGENTS.md")
        } else {
            parent.join("AGENTS.md")
        }
    } else {
        PathBuf::from("AGENTS.md")
    };

    if candidate.is_file() {
        return Some(candidate);
    }

    let fallback = PathBuf::from("AGENTS.md");
    if fallback != candidate && fallback.is_file() {
        return Some(fallback);
    }

    None
}

/// Check whether an `AGENTS.md` near `target_path` has a stamped version older
/// than the installed `rhp` compiler (`CARGO_PKG_VERSION`).
pub fn check_agents_md_staleness(target_path: &Path) -> Option<AgentsMdStaleness> {
    let path = find_agents_md(target_path)?;
    let content = fs::read_to_string(&path).ok()?;
    let stamped = parse_agents_md_version(&content)?;
    let current = env!("CARGO_PKG_VERSION");

    if is_version_older(&stamped, current) {
        Some(AgentsMdStaleness {
            path,
            stamped_version: stamped,
            current_version: current.to_string(),
        })
    } else {
        None
    }
}

/// Compare two semver-like version strings (e.g. `0.2.0` vs `0.2.1-alpha.1`).
/// Returns `true` if `stamped` is strictly older than `current`.
pub fn is_version_older(stamped: &str, current: &str) -> bool {
    let parse = |v: &str| -> ((u64, u64, u64), Option<String>) {
        let v = v.trim().strip_prefix('v').unwrap_or(v.trim());
        let (core, pre) = match v.split_once('-') {
            Some((c, p)) => (c, Some(p.to_string())),
            None => (v, None),
        };
        let mut parts = core.split('.');
        let maj = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        let min = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        let pat = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        ((maj, min, pat), pre)
    };

    let (s_core, s_pre) = parse(stamped);
    let (c_core, c_pre) = parse(current);

    if s_core != c_core {
        return s_core < c_core;
    }

    match (s_pre, c_pre) {
        (Some(_), None) => true,  // pre-release is older than release
        (None, Some(_)) => false, // release is newer than pre-release
        (Some(sp), Some(cp)) => sp < cp,
        (None, None) => false,
    }
}
