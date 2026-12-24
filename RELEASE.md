# RHP Release Guidelines

This document defines RHP's release channels, versioning policy, and the step-by-step runbook for cutting a release.

---

## Release Channels

| Channel | Tag / Trigger | Stability | Cadence |
| :--- | :--- | :--- | :--- |
| **Nightly** | Rolling `nightly` pre-release (`.github/workflows/nightly.yml`) | Experimental; built from `main` | Daily (02:00 UTC) or manual |
| **Alpha / Beta / RC** | `vX.Y.Z-alpha.N`, `vX.Y.Z-beta.N`, `vX.Y.Z-rc.N` | Pre-release; APIs/syntax may evolve | As milestones complete |
| **Stable** | `vX.Y.Z` | Production-ready (post-1.0); SemVer guaranteed | Planned minor/patch cycles |

Users can inspect releases on [GitHub Releases](https://github.com/vuenice/rhp/releases) or install via Homebrew (`brew install vuenice/rhp/rhp`) and Cargo (`cargo install rhp`).

---

## Versioning & Compatibility Policy

* **Semantic Versioning (SemVer):** RHP follows `MAJOR.MINOR.PATCH` (with `-alpha.N` / `-beta.N` / `-rc.N` suffixes during `0.x`).
* **Pre-1.0 (`0.x`):** Minor bumps (`0.2.0` → `0.3.0`) may introduce breaking language or stdlib changes, accompanied by deterministic `rhp migrate` rules wherever possible.
* **Post-1.0 (`>= 1.0.0`):**
  * `PATCH`: Bug fixes, security patches, and performance improvements with zero breaking changes.
  * `MINOR`: Backwards-compatible features, new stdlib methods, and opt-in lints.
  * `MAJOR`: Breaking changes, accompanied by `rhp migrate` automation and a documented deprecation window.

---

## Release Runbook

### 1. Pre-Release Verification
Ensure `main` is green across all CI checks (`.github/workflows/ci.yml` and `.github/workflows/malware-scan.yml`) and run locally:

```bash
cargo fmt --check
cargo clippy --all-targets
cargo test
```

### 2. Version Bump & Changelog
1. Update `version` in `Cargo.toml` (and `Cargo.lock` via `cargo check`).
2. Move items from `## Unreleased` into a dated `## vX.Y.Z` section in `website/src/content/docs/changelog.md`.
3. Verify the documentation site builds cleanly:
   ```bash
   npm ci --prefix website --legacy-peer-deps
   npm run build --prefix website
   ```
4. Commit the release preparation:
   ```bash
   git commit -am "chore(release): prepare vX.Y.Z"
   ```

### 3. Tag & Publish
Create an annotated Git tag and push it, or create a GitHub Release targeting `main`:

```bash
git tag -a vX.Y.Z -m "Release vX.Y.Z"
git push origin main vX.Y.Z
```

Creating/publishing a GitHub Release (or dispatching `.github/workflows/release.yml` manually) automatically:
1. Runs the full test suite (`rhp` + `playground`).
2. Builds release archives (`rhp`, `rhp-play`, and `rhp-bundle`) + `.sha256` checksums for Linux (`x86_64`), macOS (`aarch64`, `x86_64`), and Windows (`x86_64`).
3. Uploads all assets and checksums to the GitHub Release.
4. Publishes the crate to crates.io (when `CARGO_REGISTRY_TOKEN` is configured).

### 4. Post-Release Tasks
* Update the Homebrew formula in `vuenice/homebrew-rhp` with the new version and `.sha256` checksums.
* Announce the release in GitHub Discussions and Discord.

---

## Hotfix & Backport Policy

For critical security or regression fixes on a released `vX.Y.Z`:
1. Branch `hotfix/vX.Y.(Z+1)` from the `vX.Y.Z` tag.
2. Cherry-pick the minimal fix from `main` (or apply and port back to `main`).
3. Follow the standard Release Runbook to tag and publish `vX.Y.(Z+1)`.
