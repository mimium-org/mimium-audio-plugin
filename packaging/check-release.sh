#!/bin/bash
# Decides in GitHub Actions whether a run is a release, before anything is built. Writes the version of the plugin and
# "release" to the outputs of the step. A release is a tag v<version> on main.
set -euo pipefail
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\([^"]*\)"$/\1/p' Cargo.toml | head -n 1)
release=false

if [[ "$GITHUB_REF" == refs/tags/v* ]]; then
  if [[ "$GITHUB_REF_NAME" != "v$version" ]]; then
    echo "::error file=Cargo.toml::The tag is $GITHUB_REF_NAME, but the version of the plugin is $version"
    exit 1
  fi
  if git merge-base --is-ancestor HEAD origin/main; then
    # Without notes, the release would only fail after everything is built.
    ./packaging/release-notes.sh "$version" > /dev/null
    release=true
  else
    echo "::warning::$GITHUB_REF_NAME is not on main, so this run does not notarize the installer or draft a release"
  fi
fi

echo "version: $version, release: $release"
{
  echo "version=$version"
  echo "release=$release"
} >> "$GITHUB_OUTPUT"
