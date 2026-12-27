#!/bin/sh
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
cd "$ROOT"
VERSION=$(tr -d '[:space:]' < "$ROOT/VERSION")
case "$VERSION" in
  ''|*[!0-9]*) echo "VERSION must be a positive integer" >&2; exit 1 ;;
esac
if [ "$VERSION" -le 0 ]; then
  echo "VERSION must be a positive integer" >&2
  exit 1
fi
OUTPUT="$ROOT/build/Freeloid-${VERSION}-linux-x64-portable"
CARGO_TARGET_DIR="$ROOT/target"
export CARGO_TARGET_DIR
cargo build --workspace --release --locked
mkdir -p "$ROOT/build"
install -m 755 "$CARGO_TARGET_DIR/release/freeloid" "$OUTPUT"
printf 'Built %s\n' "$OUTPUT"
