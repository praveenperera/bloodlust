#!/usr/bin/env bash
# a retry can finish an incomplete draft but must never replace a published file
set -euo pipefail
tag=${GITHUB_REF_NAME:?}
version=${tag#v}
repo=${GITHUB_REPOSITORY:?}
releases="repos/$repo/releases"
archive="bloodlust-$version-$(jq -er .host checker/toolchain-pin.json).tar.gz"
notes=$(mktemp)
trap 'rm -f "$notes"' EXIT
awk -v version="$version" -f .github/release-notes.awk CHANGELOG.md > "$notes"
cd dist
echo "${TESTED_SHA256:?}  $archive" | sha256sum -c -
sha256sum "$archive" | cmp - "$archive.sha256"

# the API for a single tag omits drafts
release=$(gh api --paginate "$releases" | jq -esc --arg tag "$tag" '
    [.[][] | select(.tag_name == $tag)] |
    if length > 1 then error("multiple releases for the tag") else .[0] // {} end')
if [[ "$release" == '{}' ]]; then
    release=$(gh api "$releases" -f tag_name="$tag" -f name="$tag" -F draft=true -f body="$(cat "$notes")")
fi
id=$(jq -er '.id' <<< "$release")
assets=$(gh api --paginate "$releases/$id/assets" | jq -sc 'add')

verify() {
    local name=$1 asset=$2
    gh api -H 'Accept: application/octet-stream' "$releases/assets/$asset" | cmp - "$name" || {
        echo "release asset $name differs from the tested file" >&2
        exit 1
    }
}
missing=()
for name in "$archive" "$archive.sha256"; do
    asset=$(jq -r --arg name "$name" '.[] | select(.name == $name) | .id' <<< "$assets")
    if [[ -n "$asset" ]]; then
        verify "$name" "$asset"
    else
        missing+=("$name")
    fi
done
if ((${#missing[@]})); then
    gh release upload "$tag" --repo "$repo" "${missing[@]}"
    assets=$(gh api --paginate "$releases/$id/assets" | jq -sc 'add')
    for name in "${missing[@]}"; do
        asset=$(jq -er --arg name "$name" '.[] | select(.name == $name) | .id' <<< "$assets")
        verify "$name" "$asset"
    done
fi
if jq -e '.draft' <<< "$release" >/dev/null; then
    gh api -X PATCH "$releases/$id" -F draft=false -f body="$(cat "$notes")" --jq .html_url
fi
