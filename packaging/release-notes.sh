#!/bin/bash
# Prints the text of a version in CHANGELOG.md, for the notes of its release: release-notes.sh 1.0.2
set -euo pipefail
cd "$(dirname "$0")/.."

notes=$(awk -v version="$1" '
  /^## / { found = ($2 == version); next }
  found && (started || NF) { started = 1; print }
' CHANGELOG.md)

if [[ -z "$notes" ]]; then
  echo "::error file=CHANGELOG.md::CHANGELOG.md has no text for $1" >&2
  exit 1
fi
printf '%s\n' "$notes"
