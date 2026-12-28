#!/bin/sh
set -eu
cd "$(dirname -- "$0")"

mkdir -p .build
fixture=$(mktemp -d .build/release-test.XXXXXX)
fixture=$(cd "$fixture" && pwd)
trap 'rm -rf -- "$fixture"' EXIT
mkdir -p "$fixture/bin" "$fixture/app/assets" "$fixture/app/target/release"
cp release.sh package.sh check-linux-glibc.sh check-public.sh LICENSE THIRD_PARTY_NOTICES.txt "$fixture/"
cp app/Cargo.toml app/Cargo.lock "$fixture/app/"
cp app/assets/icon.png "$fixture/app/assets/"
for workflow in ci codeql; do
  awk '
    /^      - id: filter$/ { filter = 1 }
    filter && /^        run: \|$/ { script = 1; next }
    script && !/^          / { exit }
    script { print substr($0, 11) }
  ' ".github/workflows/$workflow.yml" > "$fixture/$workflow-filter.sh"
done
printf 'stale\n' > "$fixture/app/target/release/open-review"
cd "$fixture"

export REAL_GIT
REAL_GIT=$(command -v git)
cat > bin/git <<'STUB'
#!/bin/sh
case "$1" in
  fetch|push) exit 0 ;;
  *) exec "$REAL_GIT" "$@" ;;
esac
STUB
cat > bin/gh <<'STUB'
#!/bin/sh
set -eu
case "$1 $2" in
  'api repos/example/repo/pulls/1/files')
    [ "$3" = --paginate ] && [ "$4" = --jq ] || exit 1
    printf '%s\n' "$PR_FILES" | jq -r "$5"
    ;;
  'run list')
    [ "$*" = "run list --repo https://github.com/example/repo.git --workflow ci.yml --branch main --event push --commit $MAIN_SHA --limit 1 --json conclusion --jq .[0].conclusion // empty" ]
    printf '%s\n' "${CI_RESULT:-}"
    ;;
  'pr list') printf '%s\n' "${OPEN_PR:-}" ;;
  'pr create')
    if [ "${FAIL_CREATE:-}" = yes ]; then
      echo 'Fixture: PR creation failed.' >&2
      exit 1
    fi
    ;;
  *) exit 1 ;;
esac
STUB
cat > bin/cargo <<'STUB'
#!/bin/sh
set -eu
[ "$PWD" = "$FIXTURE/app" ]
[ "$*" = 'build --locked --release --bin open-review --message-format=json-render-diagnostics' ]
target=${CARGO_TARGET_DIR:-${CARGO_BUILD_TARGET_DIR:-target}}
mkdir -p "$target/release"
printf 'fresh\n' > "$target/release/open-review"
if [ "${NO_ARTIFACT:-}" = yes ]; then
  echo '{"reason":"build-finished","success":true}'
else
  binary=$(cd "$target/release" && pwd)/open-review
  jq -nc --arg binary "$binary" \
    '{reason:"compiler-artifact",target:{name:"open-review",kind:["bin"]},executable:$binary}'
fi
STUB
cat > bin/uname <<'STUB'
#!/bin/sh
case "$1" in
  -s) echo Linux ;;
  -m) echo x86_64 ;;
  *) exit 1 ;;
esac
STUB
cat > bin/objdump <<'STUB'
#!/bin/sh
printf '0000000000000000 DF *UND* 0000000000000000 (GLIBC_2.9) acosf\n'
printf '0000000000000000 DF *UND* 0000000000000000 (GLIBC_%s) asinf\n' "$GLIBC_VERSION"
STUB
chmod +x bin/*

export FIXTURE="$fixture" PATH="$fixture/bin:$PATH"

filter() {
  workflow=$1
  paths=$2
  expected=$3
  : > filter.out
  PR=1 FULL=false GITHUB_REPOSITORY=example/repo GITHUB_OUTPUT=filter.out PR_FILES="$paths" \
    sh -e "$workflow-filter.sh"
  if [ "$(cat filter.out)" != "$(printf '%b' "$expected")" ]; then
    printf 'Unexpected %s results for %s:\n' "$workflow" "$paths" >&2
    cat filter.out >&2
    exit 1
  fi
}

filter ci '[{"filename":"docs/moved.txt","previous_filename":"app/src/main.rs"}]' 'rust=true\nexamples=false'
filter ci '[{"filename":"docs/rune/example.md"}]' 'rust=false\nexamples=true'
filter ci '[{"filename":"app/Cargo.toml"}]' 'rust=true\nexamples=true'
filter ci '[{"filename":"README.md"}]' 'rust=false\nexamples=false'
filter codeql '[{"filename":"app/src/update.rs"}]' 'rust=false\nactions=false'
filter codeql '[{"filename":"app/Cargo.lock"}]' 'rust=false\nactions=false'
filter codeql '[{"filename":"docs/moved.txt","previous_filename":".github/workflows/ci.yml"}]' 'rust=false\nactions=true'
# The full-ci label still scans everything.
: > filter.out
PR=1 FULL=true GITHUB_OUTPUT=filter.out sh -e codeql-filter.sh
[ "$(cat filter.out)" = "$(printf 'rust=true\nactions=true')" ]

export GIT_AUTHOR_NAME=Fixture GIT_AUTHOR_EMAIL=someone@example.com
export GIT_COMMITTER_NAME="$GIT_AUTHOR_NAME" GIT_COMMITTER_EMAIL="$GIT_AUTHOR_EMAIL"
export GIT_CONFIG_COUNT=2 GIT_CONFIG_KEY_0=commit.gpgsign GIT_CONFIG_VALUE_0=false
export GIT_CONFIG_KEY_1=tag.gpgsign GIT_CONFIG_VALUE_1=false
git init -q -b main
git remote add origin https://github.com/example/repo.git
git add app/Cargo.toml app/Cargo.lock
git commit -qm fixture
export MAIN_SHA
MAIN_SHA=$(git rev-parse HEAD)
git update-ref refs/remotes/origin/main "$MAIN_SHA"
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' app/Cargo.toml | head -n 1)

reject() {
  expected=$1
  shift
  if output=$("$@" 2>&1); then
    echo "Expected failure: $*" >&2
    exit 1
  fi
  printf '%s\n' "$output" | grep -F "$expected" >/dev/null || { echo "$output" >&2; exit 1; }
}

for result in '' failure cancelled; do
  reject 'must pass before tagging' env CI_RESULT="$result" sh release.sh "$version"
done
test -z "$(git tag -l)"
CI_RESULT=success sh release.sh "$version"
test "$(git rev-list -1 "v$version")" = "$MAIN_SHA"

next=999.0.0
reject 'Fixture: PR creation failed.' env FAIL_CREATE=yes sh release.sh "$next"
branch_commit=$(git rev-parse "release/v$next")
sh release.sh "$next"
OPEN_PR=https://github.com/example/repo/pull/1 FAIL_CREATE=yes sh release.sh "$next"
test "$(git rev-parse "release/v$next")" = "$branch_commit"

CARGO_BUILD_TARGET_DIR='custom build' sh package.sh
test "$(tar -xOf dist/open-review-*-linux-x86_64.tar.gz open-review)" = fresh
CARGO_TARGET_DIR='relative target' sh package.sh
test "$(tar -xOf dist/open-review-*-linux-x86_64.tar.gz open-review)" = fresh
reject 'did not report exactly one' env NO_ARTIFACT=yes sh package.sh

GLIBC_VERSION=2.39 sh check-linux-glibc.sh open-review
reject 'found GLIBC_2.43' env GLIBC_VERSION=2.43 sh check-linux-glibc.sh open-review
