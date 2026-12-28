#!/bin/sh
# Ubuntu 24.04 ships glibc 2.39. Verify the executable in the release archive.
set -eu

symbols=$(objdump -T "$1")
highest=$(printf '%s\n' "$symbols" | grep -oE 'GLIBC_[0-9]+(\.[0-9]+)+' | sort -V | tail -n 1)
limit=GLIBC_2.39
if [ -z "$highest" ] || [ "$(printf '%s\n' "$highest" "$limit" | sort -V | tail -n 1)" != "$limit" ]; then
  echo "Expected glibc requirements at or below $limit; found ${highest:-none}." >&2
  exit 1
fi
echo "Highest required glibc version: $highest"
