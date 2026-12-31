#!/usr/bin/env bash
# Gets the C sources of the parsers, always in the same versions, 2026-12-31
set -e
cd "$(dirname "$0")"
mkdir -p c/download
get() {
  local file=c/download/$1-$2.crate
  # A package build puts the files here before it starts.
  [ -f "$file" ] || curl -fsSL --retry 3 -o "$file" "https://static.crates.io/crates/$1/$1-$2.crate"
  echo "$3  $file" | sha256sum -c --quiet
  tar -xzf "$file" -C c/download
  mkdir -p "$4"
  cp -r "c/download/$1-$2/src/." "$4"
}
get tree-sitter 0.26.13 17ebdd3a5a7e28a1890b876fdbd0c3c0fe0a6336cffaa104f11b9f720c9daa29 c/runtime
get tree-sitter-bash 0.25.1 9e5ec769279cc91b561d3df0d8a5deb26b0ad40d183127f409494d6d8fc53062 c/bash
get tree-sitter-powershell 0.26.6 fa49d15e5b291030a548447445e0547992eff1438e7cd9133bfec99a9ba962a9 c/powershell
mkdir -p c/include
cp -r c/download/tree-sitter-0.26.13/include/. c/include
