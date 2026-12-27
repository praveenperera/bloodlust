#!/usr/bin/env bash
# compare complete result multisets, because parallel controls can finish in any order
set -euo pipefail
if [[ $# != 8 ]]; then
    echo "usage: $0 count moves old-reports old-library old-root new-reports new-library new-root" >&2
    exit 2
fi
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
while read -r file old new; do
    before=$(sed -n "${old}p" "$4/$file")
    after=$(sed -n "${new}p" "$7/$file")
    if [[ -z $before || "$before" != "$after" ]]; then
        echo "source differs at $file $old -> $new" >&2
        exit 1
    fi
done < "$2"
normalize() {
    jq -seS --argjson count "$1" --rawfile moves "$2" --arg lib "$(realpath "$4")/" --arg root "$(realpath "$5")/" '
      if length != $count or $count < 1 or any(.result == null)
        then error("missing results") else . end |
      ($moves | split("\n") | map(select(length>0) | split(" ")) |
          map({key: ("/library/"+.[0]+":"+.[1]),value:(.[2]|tonumber)}) | from_entries) as $lines |
      map(del(.report.run_id, .report.compiler_commit) |
          walk(if type=="object" and (.file|type)=="string" then
            .file |= (if startswith($lib) then "/library/"+ltrimstr($lib)
                      elif startswith($root) then "/project/"+ltrimstr($root)
                      else sub("^/rustc/[a-f0-9]{40}/library/";"/library/")
                         | sub("^/.*/matrix-vendor-[0-9]+-[0-9]+/consumer/fixtures/vendor/";"/vendor/") end) |
            .line = ($lines[.file+":"+(.line|tostring)] // .line)
          else . end)) | sort' "$3"/*.json
}
normalize "$1" "$2" "$3" "$4" "$5" > "$work/old"
normalize "$1" /dev/null "$6" "$7" "$8" > "$work/new"
diff -u "$work/old" "$work/new"
sha256sum "$work/new"
