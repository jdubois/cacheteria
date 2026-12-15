#!/usr/bin/env bash
# Only the approved Release workflow uploads. Never retry an uncertain POST.
set -euo pipefail

api=https://central.sonatype.com/api/v1/publisher
bundle=maven-extension/target/central-bundle.zip
if [[ "${GITHUB_REF:-}" != refs/heads/main || "${GITHUB_EVENT_NAME:-}" != workflow_dispatch ||
      ! "${VERSION:-}" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ || ! -s "$bundle" ]]; then
  echo "Publishing requires a release from main and a verified release bundle." >&2
  exit 1
fi
# A retry of an earlier build failure may be the first attempt to reach Central.
for ((attempt=1; attempt<GITHUB_RUN_ATTEMPT; attempt++)); do
  jobs="repos/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID/attempts/$attempt/jobs"
  if ! gh api --paginate --slurp "$jobs" |
    jq -e 'length > 0 and all(.[].jobs[].steps[]?;
      .name != "Publish the verified bundle once" or .conclusion == "skipped")' >/dev/null; then
    echo "Cannot rule out a previous upload. Check Central Portal before recovery." >&2
    exit 1
  fi
done
: "${MAVEN_CENTRAL_USERNAME:?Missing Central Portal token username}"
: "${MAVEN_CENTRAL_PASSWORD:?Missing Central Portal token password}"
token=$(printf '%s:%s' "$MAVEN_CENTRAL_USERNAME" "$MAVEN_CENTRAL_PASSWORD" | base64 | tr -d '\n')
unset MAVEN_CENTRAL_USERNAME MAVEN_CENTRAL_PASSWORD

request() {
  printf 'Authorization: Bearer %s\n' "$token" |
    curl --silent --show-error --fail --max-time 90 --header @- --request POST "$@"
}

id=$(request --form "bundle=@$bundle;type=application/octet-stream" \
  "$api/upload?name=cacheteria-v$VERSION&publishingType=AUTOMATIC")
if [[ ! "$id" =~ ^[[:xdigit:]]{8}-([[:xdigit:]]{4}-){3}[[:xdigit:]]{12}$ ]]; then
  echo "Unexpected upload response. Check Central Portal before retrying." >&2
  exit 1
fi
echo "Central deployment: $id (https://central.sonatype.com/publishing/deployments)" | tee -a "$GITHUB_STEP_SUMMARY"
for ((attempt=1; attempt<=120; attempt++)); do
  status=$(request "$api/status?id=$id")
  if ! state=$(jq -er --arg id "$id" 'select(.deploymentId == $id) | .deploymentState' <<< "$status"); then
    echo "Invalid Central status response for deployment $id." >&2
    exit 1
  fi
  case "$state" in
    PUBLISHED)
      echo "Maven Central published $VERSION." | tee -a "$GITHUB_STEP_SUMMARY"
      exit 0 ;;
    PENDING|VALIDATING|VALIDATED|PUBLISHING) sleep 10 ;;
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
