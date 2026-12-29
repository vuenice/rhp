---
name: prepare-release
description: >-
  Use when the user asks to prepare a new RHP release, bump the version,
  update homepage/website version numbers, update the changelog, or build
  dist/ release artifacts.
---

# Prepare RHP Release

Follow this runbook to prepare a new RHP release (e.g., `v0.2.5-alpha.1`):

## 1. Determine Target Version
- Check the current version in [Cargo.toml](../../../Cargo.toml) (`[workspace.package].version`).
- Normalize the target SemVer version without the `v` prefix (e.g., `0.2.5-alpha.1`) and with the `v` prefix (e.g., `v0.2.5-alpha.1`).

## 2. Bump Versions & Package Artifacts
Run the helper script from the repository root:

```bash
./.agents/skills/prepare-release/scripts/bump-and-package.sh <version>
```

This script:
1. Updates `Cargo.toml` and refreshes `Cargo.lock` via `cargo check`.
2. Replaces the previous version across the homepage, navbar, footer, docs layout, `install.sh`, `og-image.svg`, and getting-started/tooling docs.
3. Builds release binaries and packages `rhp`, `rhp-play`, and `rhp-bundle` `.tar.gz` + `.sha256` files into `dist/`.

## 3. Update Changelog
1. Inspect commits since the last release bump:
   ```bash
   git log -n 20 --oneline
   ```
2. Add a dated `## vX.Y.Z-alpha.N (Month Year)` section right below `## Unreleased` in [changelog.md](../../../website/src/content/docs/changelog.md).

## 4. Verify
1. Build the documentation site:
   ```bash
   npm run build --prefix website
   ```
2. Run the test suite:
   ```bash
   cargo test
   ```
3. Verify `git status` and confirm the generated `.sha256` checksums in `dist/` pass `sha256sum -c`.
