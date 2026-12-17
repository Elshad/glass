#!/bin/sh
# Points the Homebrew cask (Ntarasiuk/homebrew-tap, Casks/glass.rb) at a published release:
# its version and its SHA-256. Everything else about the cask is edited in the tap.
#   scripts/homebrew.sh            the version in Cargo.toml
#   scripts/homebrew.sh 0.24.1     that version
#   scripts/homebrew.sh --print    show the updated cask, push nothing
# Commits with your own `gh` sign-in. scripts/release.sh runs it.
set -eu
cd "$(dirname "$0")/.."

print=
[ "${1:-}" != --print ] || { print=1; shift; }
version=${1:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)}
tap=repos/Ntarasiuk/homebrew-tap/contents/Casks/glass.rb
case "$version" in *-*) echo "Homebrew: $version is a pre-release; left alone."; exit 0 ;; esac

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
curl -fsSL "https://github.com/Ntarasiuk/glass/releases/download/v$version/glass-$version-darwin-universal.tar.gz.sha256" -o "$tmp/sum"
sha=$(cut -d' ' -f1 "$tmp/sum")
printf '%s' "$sha" | grep -Eqx '[0-9a-f]{64}' || { echo "Homebrew: no checksum for $version." >&2; exit 1; }

gh api "$tap" -H 'Accept: application/vnd.github.raw' > "$tmp/old.rb"
sed -e "s/^  version \".*\"/  version \"$version\"/" -e "s/^  sha256 \".*\"/  sha256 \"$sha\"/" "$tmp/old.rb" > "$tmp/new.rb"
grep -qx "  version \"$version\"" "$tmp/new.rb" && grep -qx "  sha256 \"$sha\"" "$tmp/new.rb" || { echo "Homebrew: the cask has no version or sha256 line to update." >&2; exit 1; }
if [ -n "$print" ]; then cat "$tmp/new.rb"; exit 0; fi
if cmp -s "$tmp/old.rb" "$tmp/new.rb"; then echo "Homebrew already has $version."; exit 0; fi
gh api -X PUT "$tap" -f message="glass $version" -f content="$(base64 < "$tmp/new.rb" | tr -d '\n')" \
  -f sha="$(gh api "$tap" --jq .sha)" >/dev/null
echo "Homebrew has $version."
