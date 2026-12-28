#!/bin/sh
# Cuts a versioned release of Open Review.
#   sh release.sh 0.2.0
# 1st run: main isn't at 0.2.0 yet, so it opens a PR that bumps app/Cargo.toml and Cargo.lock.
# 2nd run (after the PR is squash-merged and CI passes on main): tags main and pushes the tag.
# The Release workflow builds macOS, Linux and Windows and publishes them with notes from merged PRs.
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
version_at() {
  git show "$1:app/Cargo.toml" | sed -n 's/^version = "\(.*\)"$/\1/p' | head -n 1
}
main=$(git rev-parse origin/main)
repo=$(git remote get-url origin)
current=$(version_at "$main")

if [ "$current" = "$v" ]; then
  result=$(gh run list --repo "$repo" --workflow ci.yml --branch main --event push --commit "$main" \
    --limit 1 --json conclusion --jq '.[0].conclusion // empty')
  if [ "$result" != success ]; then
    echo "CI on main ($main) must pass before tagging v$v (latest result: ${result:-pending or missing})." >&2
    exit 1
  fi
  git tag -a "v$v" "$main" -m "Open Review v$v"
  git push origin "v$v"
  echo "Tagged v$v. Follow the build under Actions → Release."
  exit 0
fi

if ! git diff --quiet || ! git diff --cached --quiet; then
  echo "Commit or stash your changes first." >&2
  exit 1
fi
branch="release/v$v"
if git show-ref --verify --quiet "refs/heads/$branch"; then
  git switch -q "$branch"
  if [ "$(version_at HEAD)" != "$v" ]; then
    echo "$branch exists but does not bump Open Review to $v." >&2
    exit 1
  fi
else
  git switch -q -c "$branch" "$main"
  # The package version is the first `version =` line; in Cargo.lock it follows `name = "open-review"`.
  awk -v v="$v" '!done && /^version = / { $0 = "version = \"" v "\""; done = 1 } { print }' app/Cargo.toml > app/Cargo.toml.new
  mv app/Cargo.toml.new app/Cargo.toml
  awk -v v="$v" 'prev == "name = \"open-review\"" && /^version = / { $0 = "version = \"" v "\"" } { print; prev = $0 }' app/Cargo.lock > app/Cargo.lock.new
  mv app/Cargo.lock.new app/Cargo.lock
  sh check-public.sh >/dev/null
  git commit -qam "chore: release v$v"
fi
sh check-public.sh >/dev/null
git push -q -u origin "$branch"
pr=$(gh pr list --repo "$repo" --base main --head "$branch" --json url --jq '.[0].url // empty')
if [ -z "$pr" ]; then
  gh pr create --repo "$repo" --base main --head "$branch" --title "chore: release v$v" --body "Bumps Open Review from $current to $v. After squash-merging, run \`sh release.sh $v\` to tag it."
else
  echo "$pr"
fi
echo "Squash-merge that PR, then run: sh release.sh $v"
