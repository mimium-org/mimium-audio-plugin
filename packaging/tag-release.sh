#!/bin/bash
# Tags the checked-out commit of main as the release of the version in Cargo.toml, and pushes the tag.
# Prints the tag. Run by .github/workflows/release.yml.
set -euo pipefail
cd "$(dirname "$0")/.."

fail() {
  echo "::error::$1" >&2
  exit 1
}

version=$(sed -n 's/^version = "\([^"]*\)"$/\1/p' Cargo.toml | head -n 1)
[[ -n "$version" ]] || fail "Cargo.toml has no version"
tag="v$version"

version_pattern=${version//./\\.}
grep -Eq "^## $version_pattern - [0-9]{4}-[0-9]{2}-[0-9]{2}$" CHANGELOG.md \
  || fail "CHANGELOG.md has no entry for $version with a date"

# After a run that made the tag but did not start the build, the same commit may be used again.
tagged=$(git ls-remote origin "refs/tags/$tag" "refs/tags/$tag^{}" | tail -n 1 | cut -f 1)
if [[ -z "$tagged" ]]; then
  git tag "$tag"
  git push --quiet origin "refs/tags/$tag"
elif [[ "$tagged" != "$(git rev-parse HEAD)" ]]; then
  fail "$tag already exists on another commit. Set a new version in Cargo.toml"
fi

echo "$tag"
