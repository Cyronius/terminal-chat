#!/usr/bin/env bash
# Gets the Blood compiler, always in the same version, 2026-12-31. Use: get-blood.sh <new folder>
set -e
version=0.0.28
if [ "$OS" = Windows_NT ]; then
  file=blood-$version-windows-x86_64.zip
  sum=096ab95093b94792736121437f43f5eed7a240d14030196c126db79dd1f6aa0b
else
  file=blood-$version-linux-x86_64.tar.gz
  sum=6722f48ec0407017595c0539682077132385607710f1657e3766884a6483365b
fi
mkdir -p "$1"
cd "$1"
[ -f "$file" ] || curl -fsSLO --retry 3 "https://github.com/anomalyco/blood/releases/download/v$version/$file"
echo "$sum  $file" | sha256sum -c -
# Git Bash has no unzip, and its own tar cannot read a zip file.
if [ "$OS" = Windows_NT ]; then "$SYSTEMROOT/System32/tar.exe" -xf "$file"; else tar -xzf "$file"; fi
