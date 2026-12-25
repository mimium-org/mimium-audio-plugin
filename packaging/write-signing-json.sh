#!/usr/bin/env bash
# Writes the signing.json that `kompou build --signing` reads for the macOS package.
#
# Without certificates the bundles are signed ad hoc. With both certificates they and the package are
# signed with the Developer ID, and with the notary credentials the package is notarized too.
set -euo pipefail

out=${1:?usage: write-signing-json.sh <signing.json>}
app=${APPLE_APPLICATION_SIGNING_IDENTITY:-}
installer=${APPLE_INSTALLER_SIGNING_IDENTITY:-}
notary_values=("${APPLE_NOTARY_APPLE_ID:-}" "${APPLE_NOTARY_TEAM_ID:-}" "${APPLE_NOTARY_PASSWORD:-}")

if [[ -z "$app" && -z "$installer" ]]; then
  echo "no signing identities: the bundles get an ad hoc signature and the package none"
  jq -n '{signer: "apple"}' > "$out"
  exit 0
fi

if [[ -z "$app" || -z "$installer" ]]; then
  echo "set both APPLE_APPLICATION_SIGNING_IDENTITY and APPLE_INSTALLER_SIGNING_IDENTITY, or neither" >&2
  exit 1
fi

profile=
if [[ -n "${notary_values[0]}" && -n "${notary_values[1]}" && -n "${notary_values[2]}" ]]; then
  profile=mimium-notary
  xcrun notarytool store-credentials "$profile" \
    --apple-id "$APPLE_NOTARY_APPLE_ID" \
    --team-id "$APPLE_NOTARY_TEAM_ID" \
    --password "$APPLE_NOTARY_PASSWORD"
elif [[ -n "${notary_values[0]}${notary_values[1]}${notary_values[2]}" ]]; then
  echo "set all of APPLE_NOTARY_APPLE_ID, APPLE_NOTARY_TEAM_ID and APPLE_NOTARY_PASSWORD, or none" >&2
  exit 1
fi

jq -n --arg app "$app" --arg installer "$installer" --arg profile "$profile" '
  {
    signer: "apple",
    developerIdApplication: {type: "keychain", identity: $app},
    developerIdInstaller: {type: "keychain", identity: $installer}
  }
  + (if $profile == "" then {} else {notarization: {keychainProfile: $profile}} end)
' > "$out"
