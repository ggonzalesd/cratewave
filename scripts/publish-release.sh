#!/usr/bin/env bash
set -euo pipefail

cd dist
asset="cratewave-$TAG-linux-x86_64-arch.tar.gz"
sha256sum -c "$asset.sha256"

gh_repo=(--repo "$GITHUB_REPOSITORY")
tag_ref="refs/tags/$TAG"
tag_commit=''
tag_args=(--target "$GITHUB_SHA")
if git show-ref --verify --quiet "$tag_ref"; then
  tag_commit=$(git rev-parse --verify "$tag_ref^{commit}")
  if [[ "$tag_commit" != "$GITHUB_SHA" ]]; then
    echo "Tag $TAG already points to $tag_commit instead of $GITHUB_SHA." >&2
    exit 1
  fi
  tag_args=(--verify-tag)
fi

if release=$(gh release view "$TAG" "${gh_repo[@]}" --json isDraft,targetCommitish,assets); then
  if [[ $(jq -r '.isDraft' <<< "$release") == false ]]; then
    test "$tag_commit" = "$GITHUB_SHA"
    jq -e --arg asset "$asset" '([.assets[].name] | index($asset) and index($asset + ".sha256"))' <<< "$release" > /dev/null
    echo "Release $TAG is already published."
    exit 0
  fi
  if [[ -z "$tag_commit" && $(jq -r '.targetCommitish' <<< "$release") != "$GITHUB_SHA" ]]; then
    echo "Draft release $TAG belongs to a different commit." >&2
    exit 1
  fi
else
  gh release create "$TAG" "${gh_repo[@]}" "${tag_args[@]}" --draft --generate-notes
fi

gh release upload "$TAG" "${gh_repo[@]}" --clobber "$asset" "$asset.sha256"
gh release edit "$TAG" "${gh_repo[@]}" --draft=false
