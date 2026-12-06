#!/bin/sh
# Publishes dist/web (scripts/build-web.sh) as a GitHub release of the current commit, tagged web-<commit>, and
# prints the pin for Whizzle's apps/desktop/whizzleword.json. The commit must be pushed and the tree clean, so the
# release always matches code anyone can check out.
set -eu
cd "$(dirname "$0")/.."
repository=TradeScriptHQ/whizzle-docs
if [ -n "$(git status --porcelain)" ]; then
  echo "The working tree has changes; commit them first." >&2
  exit 1
fi
commit=$(git rev-parse HEAD)
if ! git branch -r --contains "$commit" | grep -q .; then
  echo "Commit $commit isn't pushed; push it first." >&2
  exit 1
fi
[ -f dist/web/index.html ] || { echo "dist/web is empty; run scripts/build-web.sh first." >&2; exit 1; }
short=$(git rev-parse --short=10 HEAD)
tag="web-$short"
asset="whizzleword-web-$short.tar.gz"
tar -czf "dist/$asset" -C dist/web .
sha256=$(shasum -a 256 "dist/$asset" | awk '{ print $1 }')
gh release create "$tag" "dist/$asset" --repo "$repository" --target "$commit" \
  --title "Web editor $short" --notes "The web editor Whizzle embeds, built by scripts/build-web.sh from $commit."
cat <<JSON
{
  "repository": "$repository",
  "tag": "$tag",
  "asset": "$asset",
  "sha256": "$sha256"
}
JSON
