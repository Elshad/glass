#!/bin/sh
# Ships the version in Cargo.toml: tags it, waits for the Release workflow to publish it on
# GitHub, then deploys glassdesk.dev with wrangler (your own `wrangler login`) so the
# installer, downloads and in-app updates serve it, and updates the Homebrew cask.
# Run from main once the release PR merged.
#   scripts/release.sh            tag, wait, deploy
#   scripts/release.sh deploy     just the deploy (the GitHub release already exists)
set -eu
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
tag="v$version"
repo=Ntarasiuk/glass

if [ "${1:-}" != deploy ]; then
  git fetch -q origin main --tags
  test "$(git rev-parse HEAD)" = "$(git rev-parse origin/main)" || { echo "Check out an up-to-date main first."; exit 1; }
  grep -qx "## $version" CHANGELOG.md || { echo "CHANGELOG.md has no '## $version' entry."; exit 1; }
  if ! git rev-parse -q --verify "refs/tags/$tag" >/dev/null; then
    git tag "$tag"
    git push -q origin "$tag"
    echo "Tagged $tag."
  fi
  # The run for this tag's commit, once GitHub has started it (a tag made again, after a
  # cancelled release, still lists the old run under its name).
  run=
  commit=$(git rev-parse "$tag^{commit}")
  for _ in $(seq 60); do
    run=$(gh run list -R "$repo" -w Release -b "$tag" -c "$commit" -L 1 --json databaseId -q '.[0].databaseId')
    [ -n "$run" ] && break
    sleep 5
  done
  [ -n "$run" ] || { echo "No Release run started for $tag."; exit 1; }
  # Polled rather than `gh run watch`, which gives up on the first network hiccup.
  while :; do
    state=$(gh run view "$run" -R "$repo" --json status,conclusion -q '.status + " " + .conclusion' 2>/dev/null) || { sleep 30; continue; }
    case "$state" in
      "completed success") echo "Release $tag published."; break ;;
      completed*) echo "The Release run ended: ${state#completed }. See: gh run view $run -R $repo"; exit 1 ;;
    esac
    sleep 30
  done
fi

gh release view "$tag" -R "$repo" >/dev/null || { echo "No GitHub release $tag yet."; exit 1; }

# Deploy from a clean copy of the tag; the build fetches the release files into its ../dist.
tree=$(mktemp -d)/glass
git worktree add -q --detach "$tree" "$tag"
trap 'git worktree remove --force "$tree"' EXIT
(cd "$tree/site" && npm ci --no-audit --no-fund && npm run deploy)

# Live: the update check and the installer must see the new version.
served=
for _ in $(seq 12); do
  live=$(curl -fsS "https://glassdesk.dev/version.json?$(date +%s)" | sed -n 's/.*"version" *: *"\([^"]*\)".*/\1/p')
  [ "$live" = "$version" ] && { echo "glassdesk.dev serves $version."; served=1; break; }
  sleep 5
done
[ -n "$served" ] || { echo "glassdesk.dev still serves ${live:-nothing} (expected $version)."; exit 1; }

# The release is out either way; only the Homebrew cask would be behind.
scripts/homebrew.sh "$version" || { echo "The Homebrew cask wasn't updated. Try again: scripts/homebrew.sh $version"; exit 1; }
