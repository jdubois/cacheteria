#!/usr/bin/env bash
# Versioned releases are dispatched from main. GITHUB_REF never becomes the new tag.
set -euo pipefail

fail() {
  echo "::error::$*" >&2
  exit 1
}

[[ "$GITHUB_EVENT_NAME" == workflow_dispatch && "$GITHUB_REF" == refs/heads/main ]] ||
  fail "Release must be dispatched from main."
[[ "$VERSION" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] ||
  fail "Enter X.Y.Z without a v prefix or SNAPSHOT suffix."
tag="v$VERSION"
repo="repos/$GITHUB_REPOSITORY"

check_main() {
  local head conclusion
  head=$(gh api "$repo/commits/main" --jq .sha)
  [[ "$head" == "$GITHUB_SHA" ]] || fail "main moved. Review the new commit and start a new release."
  conclusion=$(gh api "$repo/actions/workflows/ci.yml/runs?branch=main&head_sha=$head&per_page=100" \
    --jq '[.workflow_runs[] | select(.event == "push" or .event == "workflow_dispatch")][0].conclusion')
  [[ "$conclusion" == success ]] || fail "CI must pass on main at $head before releasing."
}

check_source() {
  local tags
  check_main
  tags=$(git ls-remote --refs origin "refs/tags/$tag")
  [[ -z "$tags" ]] || fail "$tag already exists. Never replace a release tag."
}

check_approval() {
  # An absent or misconfigured environment must not silently authorize publication.
  gh api "$repo/actions/runs/${1:-$GITHUB_RUN_ID}/approvals" |
    jq -e 'any(.[]; .state == "approved" and .user.login == "jdubois" and
      any(.environments[]; .name == "release"))' >/dev/null ||
    fail "The release deployment must be approved by @jdubois."
}

tag_commit() {
  local remote
  remote=$(git ls-remote --exit-code origin "refs/tags/$tag^{}")
  echo "${remote%%[[:space:]]*}"
}

require_unused() {
  local status
  status=$(curl -sSL --max-time 30 -o /dev/null -w '%{http_code}' "$1")
  [[ "$status" == 404 ]] || fail "Expected an unused version at $1, got HTTP $status."
}

check_destinations() {
  local revision=$1 image="https://hub.docker.com/v2/repositories/jdubois/cacheteria/tags/$VERSION"
  require_unused "https://repo.maven.apache.org/maven2/com/julien-dubois/cacheteria/cacheteria-maven-extension/$VERSION/cacheteria-maven-extension-$VERSION.pom"
  if [[ -z "${PUBLISHED_IMAGE_DIGEST:-}" ]]; then
    require_unused "$image"
    return
  fi

  [[ "$PUBLISHED_IMAGE_DIGEST" =~ ^sha256:[0-9a-f]{64}$ ]] || fail "Expected a Docker manifest digest."
  curl -fsSL --max-time 30 "$image" |
    jq -e --arg digest "$PUBLISHED_IMAGE_DIGEST" '.digest == $digest' >/dev/null ||
    fail "Docker Hub $VERSION does not match the supplied manifest digest."
  docker buildx imagetools inspect "jdubois/cacheteria@$PUBLISHED_IMAGE_DIGEST" --format '{{json .Image}}' |
    jq -e --arg sha "$revision" --arg version "$VERSION" '
      all(.["linux/amd64"], .["linux/arm64"];
        .config.Labels["org.opencontainers.image.revision"] == $sha and
        .config.Labels["org.opencontainers.image.version"] == $version)
    ' >/dev/null || fail "Both Docker platforms must match $tag at $revision."
}

case "$1" in
  recover)
    [[ "$RESUME_RUN" =~ ^[1-9][0-9]*$ ]] || fail "Enter the original numeric Release run ID."
    check_main
    check_approval "$RESUME_RUN"
    revision=$(tag_commit)
    [[ "$revision" =~ ^[0-9a-f]{40}$ ]] || fail "Missing annotated $tag."
    parent=$(gh api "$repo/commits/$revision" --jq '.parents[].sha')
    run="$repo/actions/runs/$RESUME_RUN"
    gh api "$run" | jq -e --arg parent "$parent" '
      .path == ".github/workflows/release.yml" and .event == "workflow_dispatch" and
      .head_branch == "main" and .head_sha == $parent and .conclusion == "failure" and .run_attempt == 1
    ' >/dev/null || fail "Not the original failed Release run for $tag."
    gh api "$run/jobs?per_page=100" | jq -e --arg tag "$tag" --arg digest "${PUBLISHED_IMAGE_DIGEST:-}" '
      .jobs | map({key: .name, value: .}) | from_entries |
      .["Approve and sign " + $tag].conclusion == "success" and .["Publish " + $tag].conclusion == "success" and
      (.["Release engine container / Publish multi-platform image"].conclusion == "skipped" or
        ($digest != "" and .["Release engine container / Publish multi-platform image"].conclusion == "success")) and
      (.["Publish extension"].conclusion == "skipped" or
        any(.["Publish extension / publish"].steps[]?;
          .name == "Publish the verified bundle once" and .conclusion == "skipped"))
    ' >/dev/null || fail "Recovery requires a published GitHub release and a skipped Central upload."
    check_destinations "$revision"
    dir="$RUNNER_TEMP/recovery"
    gh run download "$RESUME_RUN" -R "$GITHUB_REPOSITORY" --name central-bundle --dir "$dir"
    gh release download "$tag" -R "$GITHUB_REPOSITORY" --dir "$dir" \
      -p COMMIT -p cacheteria-maven-extension.jar -p cacheteria-maven-extension.pom
    [[ "$(cat "$dir/COMMIT")" == "$revision" ]] || fail "GitHub release does not match $tag."
    for ext in jar pom; do
      unzip -p "$dir/central-bundle.zip" "*/cacheteria-maven-extension-$VERSION.$ext" |
        cmp - "$dir/cacheteria-maven-extension.$ext" || fail "Original bundle differs from the published $ext."
    done
    echo "revision=$revision" >> "$GITHUB_OUTPUT"
    if [[ -n "${PUBLISHED_IMAGE_DIGEST:-}" ]]; then
      echo "Recover Maven Central only. Keep Docker manifest $PUBLISHED_IMAGE_DIGEST." >> "$GITHUB_STEP_SUMMARY"
    else
      echo "Recover Docker Hub and Maven Central." >> "$GITHUB_STEP_SUMMARY"
    fi
    echo "Use the original signed bundle from run $RESUME_RUN for $tag at $revision." >> "$GITHUB_STEP_SUMMARY"
    ;;
  resume)
    check_approval
    check_main
    [[ -n "$REVISION" && "$(tag_commit)" == "$REVISION" ]] || fail "Release tag changed during review."
    check_destinations "$REVISION"
    ;;
  preflight|prepare)
    [[ -z "${PUBLISHED_IMAGE_DIGEST:-}" ]] || fail "A Docker digest requires a recovery run ID."
    [[ "$(git rev-parse HEAD)" == "$GITHUB_SHA" ]] || fail "Wrong checkout for release."
    git diff --exit-code HEAD
    check_source
    if [[ "$1" == prepare ]]; then
      check_approval
    fi
    python3 scripts/release_version.py --prepare "$VERSION"
    git diff --cached --check
    if [[ "$1" == preflight ]]; then
      {
        echo "### $tag from $GITHUB_SHA"
        echo "Approve only to publish GitHub binaries, Docker Hub and the Maven Central extension."
        echo '```'
        git diff --cached --stat
        echo '```'
      } >> "$GITHUB_STEP_SUMMARY"
    else
      git config user.name 'github-actions[bot]'
      git config user.email '41898282+github-actions[bot]@users.noreply.github.com'
      git commit -m "Release $tag"
    fi
    ;;
  push)
    check_source
    sha=$(git rev-parse HEAD)
    [[ "$(git rev-parse HEAD^)" == "$GITHUB_SHA" && "$(git rev-parse "$tag^{commit}")" == "$sha" ]] ||
      fail "Release tag or parent does not match the approved commit."
    git diff --exit-code HEAD
    git -c 'credential.helper=!gh auth git-credential' push --atomic origin \
      "HEAD:refs/heads/main" "refs/tags/$tag:refs/tags/$tag"
    remote=$(git ls-remote --exit-code origin "refs/tags/$tag")
    [[ "${remote%%[[:space:]]*}" == "$(git rev-parse "refs/tags/$tag")" ]] ||
      fail "Remote tag differs from the signed tag."
    echo "sha=$sha" >> "$GITHUB_OUTPUT"
    ;;
  verify)
    check_approval
    python3 scripts/release_version.py --tag "$tag"
    [[ "$(tag_commit)" == "$(git rev-parse HEAD)" ]] || fail "Remote $tag does not match the checkout."
    ;;
  *) fail "Expected preflight, prepare, push, verify, recover or resume." ;;
esac
