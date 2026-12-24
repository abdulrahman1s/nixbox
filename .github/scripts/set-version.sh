#!/usr/bin/env bash
# set-version.sh <version>: in Cargo.toml and Cargo.lock, which Nix reads too.
set -euo pipefail
cd "$(dirname "$0")/../.."

version=${1:?which version?}
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || { echo "$version is no version" >&2; exit 1; }

# Only the first version after the name: dependencies have versions as well.
for file in Cargo.toml Cargo.lock; do
  awk -v version="$version" '
    /^name = "nixbox"$/ { own = 1 }
    own && /^version = / { $0 = "version = \"" version "\""; own = 0; found = 1 }
    { print }
    END { exit !found }
  ' "$file" > "$file.new"
  mv "$file.new" "$file"
done
