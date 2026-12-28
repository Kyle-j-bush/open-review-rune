#!/bin/sh
# Checks tracked and staged files before they reach this public repo:
#   - no file over 1 MB (shrink screenshots: `sips -Z 1360 shot.png`)
#   - no real home folders, OpenCode session IDs, emails or access tokens
# Placeholders are fine: /Users/me, /home/you, ses_1, someone@example.com.
#   sh check-public.sh
set -eu
cd "$(dirname -- "$0")"

max=1048576
fail=0

big=$(git ls-files --format='%(objectsize) %(path)' | awk -v max="$max" '$1 > max')
if [ -n "$big" ]; then
  echo "Files over 1 MB:" >&2
  echo "$big" >&2
  fail=1
fi

home='(/Users/|/home/|[A-Za-z]:[\\]{1,2}Users[\\]{1,2})'
personal="${home}"'[A-Za-z0-9._-]+|ses_[A-Za-z0-9]{20,}|gh[oprsu]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{30,}|sk-[A-Za-z0-9_-]{20,}|[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}'
allowed="^.*:[0-9]+:(${home}"'(me|you|example)|[^@]+@(example\.(com|org|net)|users\.noreply\.github\.com)|git@github\.com)$'
matches=$(git grep --cached --no-color -noIE "$personal" -- . ':!check-public.sh') || [ "$?" -eq 1 ]
found=$(printf '%s\n' "$matches" | grep -vE "^$|$allowed") || [ "$?" -eq 1 ]
if [ -n "$found" ]; then
  echo "Personal details (use a placeholder such as /Users/me or ses_1):" >&2
  echo "$found" >&2
  fail=1
fi

[ "$fail" = 0 ] && echo "Public check passed."
exit "$fail"
