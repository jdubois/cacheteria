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

check_source() {
  local head conclusion tags
  head=$(gh api "$repo/commits/main" --jq .sha)
  [[ "$head" == "$GITHUB_SHA" ]] || fail "main moved. Review the new commit and start a new release."
  conclusion=$(gh api "$repo/actions/workflows/ci.yml/runs?branch=main&head_sha=$head&per_page=100" \
    --jq '[.workflow_runs[] | select(.event == "push" or .event == "workflow_dispatch")][0].conclusion')
  [[ "$conclusion" == success ]] || fail "CI must pass on main at $head before releasing."
  tags=$(git ls-remote --refs origin "refs/tags/$tag")
  [[ -z "$tags" ]] || fail "$tag already exists. Never replace a release tag."
}

check_approval() {
  # An absent or misconfigured environment must not silently authorize publication.
  gh api "$repo/actions/runs/$GITHUB_RUN_ID/approvals" |
    jq -e 'any(.[]; .state == "approved" and .user.login == "jdubois" and
      any(.environments[]; .name == "release"))' >/dev/null ||
    fail "The release deployment must be approved by @jdubois."
}

case "$1" in
  preflight|prepare)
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
    remote=$(git ls-remote --exit-code origin "refs/tags/$tag^{}")
    [[ "${remote%%[[:space:]]*}" == "$(git rev-parse HEAD)" ]] || fail "Remote $tag does not match the checkout."
    ;;
  *) fail "Expected preflight, prepare, push or verify." ;;
esac
