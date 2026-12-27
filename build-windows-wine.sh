#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd -- "$(dirname -- "$0")" && pwd)"
cd "$ROOT"

TOOLCHAIN="${FREELOID_MINGW64:-${MINGW64_HOME:-}}"
TARGET='x86_64-pc-windows-gnu'

if ! command -v wine >/dev/null 2>&1; then
    printf 'Wine is required to run the compact MinGW toolchain.\n' >&2
    exit 1
fi
if ! command -v llvm-dlltool >/dev/null 2>&1; then
    printf 'LLVM llvm-dlltool is required to create Windows import libraries.\n' >&2
    exit 1
fi
if [[ -z "$TOOLCHAIN" ]]; then
    GCC_PATH="$(command -v x86_64-w64-mingw32-gcc.exe || true)"
    if [[ -n "$GCC_PATH" ]]; then
        TOOLCHAIN="$(dirname -- "$(dirname -- "$GCC_PATH")")"
    else
        printf 'Set FREELOID_MINGW64 to the MinGW-w64 mingw64 directory.\n' >&2
        exit 1
    fi
fi
if [[ ! -x "$ROOT/tools/x86_64-w64-mingw32-gcc" ]]; then
    printf 'The project MinGW wrapper is missing.\n' >&2
    exit 1
fi
if [[ ! -f "$TOOLCHAIN/bin/x86_64-w64-mingw32-gcc.exe" ]]; then
    printf 'MinGW-w64 GCC was not found at %s\n' "$TOOLCHAIN" >&2
    exit 1
fi

export FREELOID_MINGW64="$TOOLCHAIN"
rustup target add "$TARGET"

export PATH="$ROOT/tools:$PATH"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="$ROOT/tools/freeloid-windows-linker"
export CC_x86_64_pc_windows_gnu="$ROOT/tools/x86_64-w64-mingw32-gcc"
export AR_x86_64_pc_windows_gnu="$ROOT/tools/x86_64-w64-mingw32-ar"
export RANLIB_x86_64_pc_windows_gnu="$ROOT/tools/x86_64-w64-mingw32-ranlib"
export CARGO_TARGET_DIR="$ROOT/target"
# Native Windows builds use the fast UCRT runtime (ucrt64); select the same
# CRT flavor inside the Wine MinGW toolchain.
export CFLAGS_x86_64_pc_windows_gnu="-mcrtdll=ucrt"
export CXXFLAGS_x86_64_pc_windows_gnu="-mcrtdll=ucrt"

cargo build -p freeloid --release --locked --target "$TARGET"

VERSION=$(tr -d '[:space:]' < "$ROOT/VERSION")
case "$VERSION" in
    ''|*[!0-9]*) printf 'VERSION must be a positive integer\n' >&2; exit 1 ;;
esac
if [ "$VERSION" -le 0 ]; then
    printf 'VERSION must be a positive integer\n' >&2
    exit 1
fi
OUTPUT="$ROOT/build/Freeloid-${VERSION}-windows-x64-portable.exe"
mkdir -p "$ROOT/build"
cp "$ROOT/target/$TARGET/release/freeloid.exe" "$OUTPUT"
printf 'Built %s\n' "$OUTPUT"
