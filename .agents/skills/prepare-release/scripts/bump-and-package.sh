#!/usr/bin/env bash
set -euo pipefail

if [ $# -lt 1 ]; then
  echo "Usage: $0 <version> (e.g. 0.2.5-alpha.1 or v0.2.5-alpha.1)" >&2
  exit 1
fi

NEW_VER="${1#v}"
NEW_TAG="v${NEW_VER}"

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../../.." && pwd)"
cd "$REPO_ROOT"

OLD_VER="$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)"
if [ -z "$OLD_VER" ]; then
  echo "Error: could not detect current version in Cargo.toml" >&2
  exit 1
fi

echo "Bumping version: ${OLD_VER} -> ${NEW_VER}"

# 1. Update Cargo.toml
sed -i -E "0,/^version = \"${OLD_VER//./\\.}\"/s//version = \"${NEW_VER}\"/" Cargo.toml

# 2. Update website version references
WEBSITE_FILES=(
  "website/public/install.sh"
  "website/public/og-image.svg"
  "website/src/components/Navbar.astro"
  "website/src/components/Footer.astro"
  "website/src/components/landing/Hero.astro"
  "website/src/components/landing/InteractiveShowcase.astro"
  "website/src/layouts/DocsLayout.astro"
  "website/src/content/docs/getting-started/hello-world.md"
  "website/src/content/docs/getting-started/installation.md"
  "website/src/content/docs/tooling/playground.md"
)

for file in "${WEBSITE_FILES[@]}"; do
  if [ -f "$file" ]; then
    sed -i "s/${OLD_VER//./\\.}/${NEW_VER}/g" "$file"
  fi
done

# 3. Refresh Cargo.lock and build release binaries
cargo check
cargo build --release

if [ -f "playground/Cargo.toml" ] && [ ! -f "playground/target/release/rhp-play" ]; then
  cargo build --release --manifest-path playground/Cargo.toml
fi

# 4. Package dist/ artifacts
TARGET="${TARGET:-$(rustc -vV | awk '/^host:/ { print $2 }')}"
mkdir -p dist

STAGING="$(mktemp -d)"
trap 'rm -rf "$STAGING"' EXIT

mkdir -p "$STAGING/rhp" "$STAGING/rhp_play" "$STAGING/bundle"

cp target/release/rhp README.md "$STAGING/rhp/"
tar -czf "dist/rhp-${NEW_TAG}-${TARGET}.tar.gz" -C "$STAGING/rhp" .

if [ -f "playground/target/release/rhp-play" ]; then
  cp playground/target/release/rhp-play playground/README.md "$STAGING/rhp_play/"
  tar -czf "dist/rhp-play-${NEW_TAG}-${TARGET}.tar.gz" -C "$STAGING/rhp_play" .

  cp target/release/rhp playground/target/release/rhp-play README.md "$STAGING/bundle/"
  tar -czf "dist/rhp-bundle-${NEW_TAG}-${TARGET}.tar.gz" -C "$STAGING/bundle" .
fi

# 5. Generate and verify SHA-256 checksums
(
  cd dist
  for archive in "rhp-${NEW_TAG}-${TARGET}.tar.gz" "rhp-play-${NEW_TAG}-${TARGET}.tar.gz" "rhp-bundle-${NEW_TAG}-${TARGET}.tar.gz"; do
    if [ -f "$archive" ]; then
      sha256sum "$archive" > "${archive}.sha256"
      sha256sum -c "${archive}.sha256"
    fi
  done
)

echo "Release ${NEW_TAG} prepared in dist/"
