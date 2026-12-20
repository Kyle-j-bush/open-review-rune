#!/bin/sh
# Cuts a versioned release of Open Review.
#   sh release.sh 0.2.0
# 1st run: main isn't at 0.2.0 yet, so it opens a PR that bumps app/Cargo.toml and Cargo.lock.
# 2nd run (after that PR is squash-merged): tags main as v0.2.0 and pushes the tag. The Release
# workflow then builds macOS, Linux and Windows and publishes them with notes from merged PRs.
# Versions with a suffix (0.3.0-beta.1) are published as pre-releases.
set -eu

v=${1:-}
v=${v#v}
echo "$v" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$' || { echo "Usage: sh release.sh <version>, such as 0.2.0" >&2; exit 1; }
cd "$(dirname -- "$0")"

git fetch -q origin main --tags
if git rev-parse -q --verify "refs/tags/v$v" >/dev/null; then
  echo "v$v already exists." >&2
  exit 1
fi
current=$(git show origin/main:app/Cargo.toml | sed -n 's/^version = "\(.*\)"$/\1/p' | head -n 1)

if [ "$current" = "$v" ]; then
  git tag -a "v$v" origin/main -m "Open Review v$v"
  git push origin "v$v"
  echo "Tagged v$v. Follow the build under Actions → Release."
  exit 0
fi

git diff --quiet && git diff --cached --quiet || { echo "Commit or stash your changes first." >&2; exit 1; }
branch="release/v$v"
git switch -q -c "$branch" origin/main
# The package version is the first `version =` line; in Cargo.lock it follows `name = "open-review"`.
awk -v v="$v" '!done && /^version = / { $0 = "version = \"" v "\""; done = 1 } { print }' app/Cargo.toml > app/Cargo.toml.new
mv app/Cargo.toml.new app/Cargo.toml
awk -v v="$v" 'prev == "name = \"open-review\"" && /^version = / { $0 = "version = \"" v "\"" } { print; prev = $0 }' app/Cargo.lock > app/Cargo.lock.new
mv app/Cargo.lock.new app/Cargo.lock
sh check-public.sh >/dev/null
git commit -qam "chore: release v$v"
git push -q -u origin "$branch"
gh pr create --base main --title "chore: release v$v" --body "Bumps Open Review from $current to $v. After squash-merging, run \`sh release.sh $v\` to tag it."
echo "Squash-merge that PR, then run: sh release.sh $v"
