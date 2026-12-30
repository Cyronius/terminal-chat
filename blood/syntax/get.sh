#!/usr/bin/env bash
# Copies the parser sources of the Rust program, in the same versions, 2026-12-30
set -e
cd "$(dirname "$0")"
from=$(ls -d "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/ | head -1)
mkdir -p c/runtime c/include c/bash c/powershell
cp -r "$from"/tree-sitter-0.26.13/src/. c/runtime
cp -r "$from"/tree-sitter-0.26.13/include/. c/include
cp -r "$from"/tree-sitter-bash-0.25.1/src/. c/bash
cp -r "$from"/tree-sitter-powershell-0.26.6/src/. c/powershell
