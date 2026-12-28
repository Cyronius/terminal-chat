#!/bin/bash
# Runs the named groups of end-to-end checks. 2026-12-27
bad=0
for group in "$@"; do
  echo "::group::$group"
  out=$(timeout 300 target/debug/examples/drive "$group" 2>&1)
  echo "$out"
  echo "::endgroup::"
  last=$(tail -1 <<<"$out")
  echo "$group: $last"
  [[ $last =~ ^[1-9][0-9]*\ passed,\ 0\ failed$ ]] || bad=1
done
exit $bad
