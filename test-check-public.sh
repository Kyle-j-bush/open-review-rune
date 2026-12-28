#!/bin/sh
set -eu
cd "$(dirname -- "$0")"

mkdir -p .build
fixture=$(mktemp -d .build/check-public.XXXXXX)
trap 'rm -rf -- "$fixture"' EXIT
cp check-public.sh "$fixture/"

(
  cd "$fixture"
  git init -q

  prefix='C:\'
  escaped_prefix='C:\\'
  linux_home='/home/'
  mac_home='/Users/'
  account=fixture-user
  token_suffix=abcdefghijklmnopqrstuvwxyz0123456789
  failed=0

  printf '%s\n' '/Users/me/a /home/you' "${prefix}Users\\example\\x" \
    'someone@example.com git@github.com' > fixture.txt
  git add -- fixture.txt
  sh check-public.sh

  for entry in \
    "${prefix}Users\\$account\\x" \
    "${escaped_prefix}Users\\\\$account\\\\x" \
    "HOME=$linux_home$account" \
    "/Users/me/a and $mac_home$account/b" \
    "someone@example.org and ${account}@invalid.test" \
    "github_pat_$token_suffix" \
    "ghr_$token_suffix"
  do
    printf '%s\n' "$entry" > fixture.txt
    git add -- fixture.txt
    if output=$(sh check-public.sh 2>&1); then
      printf 'Expected rejection: %s\n' "$entry" >&2
      failed=1
    elif ! printf '%s\n' "$output" | grep -q '^fixture\.txt:1:'; then
      printf 'Missing fixture location: %s\n' "$output" >&2
      failed=1
    fi
  done
  exit "$failed"
)
