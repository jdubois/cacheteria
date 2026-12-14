#!/usr/bin/env bash
# Upload once for validation. Leave publication to the maintainer in Central Portal.
set -euo pipefail

api=https://central.sonatype.com/api/v1/publisher
bundle=maven-extension/target/central-bundle.zip
if [[ ! "${GITHUB_REF:-}" =~ ^refs/tags/v[0-9]+\.[0-9]+\.[0-9]+$ || ! -s "$bundle" ]]; then
  echo "Staging requires a version tag and a verified release bundle." >&2
  exit 1
fi
: "${MAVEN_CENTRAL_USERNAME:?Missing Central Portal token username}"
: "${MAVEN_CENTRAL_PASSWORD:?Missing Central Portal token password}"
token=$(printf '%s:%s' "$MAVEN_CENTRAL_USERNAME" "$MAVEN_CENTRAL_PASSWORD" | base64 | tr -d '\n')
unset MAVEN_CENTRAL_USERNAME MAVEN_CENTRAL_PASSWORD

request() {
  printf 'Authorization: Bearer %s\n' "$token" |
    curl --silent --show-error --fail --max-time 90 --header @- --request POST "$@"
}

id=$(request --form "bundle=@$bundle;type=application/octet-stream" \
  "$api/upload?name=cacheteria-${GITHUB_REF#refs/tags/}&publishingType=USER_MANAGED")
if [[ ! "$id" =~ ^[[:xdigit:]]{8}-([[:xdigit:]]{4}-){3}[[:xdigit:]]{12}$ ]]; then
  echo "Unexpected upload response. Check Central Portal before retrying." >&2
  exit 1
fi
echo "Central deployment: $id (https://central.sonatype.com/publishing/deployments)"
for ((attempt=1; attempt<=60; attempt++)); do
  status=$(request "$api/status?id=$id")
  if ! state=$(jq -er --arg id "$id" 'select(.deploymentId == $id) | .deploymentState' <<< "$status"); then
    echo "Invalid Central status response for deployment $id." >&2
    exit 1
  fi
  case "$state" in
    VALIDATED)
      echo "Validation passed. Review and publish manually in Central Portal."
      exit 0 ;;
    PENDING|VALIDATING) sleep 10 ;;
    FAILED)
      jq '.errors' <<< "$status" >&2
      exit 1 ;;
    *)
      echo "Unexpected Central deployment state: $state" >&2
      exit 1 ;;
  esac
done
echo "Validation timed out. Check deployment $id in Central Portal before retrying." >&2
exit 1
