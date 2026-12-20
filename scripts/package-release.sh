#!/usr/bin/env bash
set -euo pipefail

if [[ "$(uname -s)" != Linux || "$(uname -m)" != x86_64 ]]; then
  echo "This release package targets Arch Linux x86_64." >&2
  exit 1
fi
pkg-config --exists --print-errors libpipewire-0.3

cargo build --locked --release --package cratewave
binary="${CARGO_TARGET_DIR:-target}/release/cratewave"
read -r product version < <("$binary" --version)
if [[ "$product" != cratewave || -z "$version" ]]; then
  echo "Unexpected Cratewave version string." >&2
  exit 1
fi
if [[ -n "${CRATEWAVE_RELEASE_TAG:-}" && "$CRATEWAVE_RELEASE_TAG" != "v$version" ]]; then
  echo "Tag $CRATEWAVE_RELEASE_TAG does not match package version $version." >&2
  exit 1
fi

stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
install -Dm755 "$binary" "$stage/payload/bin/cratewave"
asset="cratewave-v$version-linux-x86_64-arch.tar.gz"
mkdir -p dist "$stage/extracted"
tar -czf "$stage/$asset" -C "$stage/payload" bin/cratewave
tar -xzf "$stage/$asset" -C "$stage/extracted"
test "$("$stage/extracted/bin/cratewave" --version)" = "cratewave $version"
mv -- "$stage/$asset" "dist/$asset"
(cd dist && sha256sum -- "$asset" > "$asset.sha256")
