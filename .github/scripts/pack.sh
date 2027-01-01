#!/usr/bin/env bash
# pack.sh <folder>: put what is built into <folder>/nixbox-<system>.tar.zst, for
# the system this runs on.
#
# The programs need libraries of the Nix store, so a bare program would not run.
# The file is a binary cache with the packages of this repository; everything
# else in it comes from cache.nixos.org.
set -euo pipefail
cd "$(dirname "$0")/../.."

mkdir -p "$1"
target=$(realpath "$1")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
name=nixbox-$(uname -m)-linux
cache=$work/$name

nix build .#default .#pin --print-build-logs --no-update-lock-file --out-link "$work/result"
nix copy --to "file://$cache?compression=zstd" "$work"/result*
for info in "$cache"/*.narinfo; do
  if grep -q '^Sig: cache\.nixos\.org-1:' "$info"; then
    rm "$cache/$(sed -n 's/^URL: //p' "$info")" "$info"
  fi
done

{
  echo 'Extract this folder, then, in the folder:'
  echo
  for package in "$work"/result*; do
    echo "  sudo nix-store --realise $(readlink "$package") --option extra-substituters \"file://\$PWD?trusted=true\""
  done
} > "$cache/README.txt"
tar --zstd --sort=name --owner=0 --group=0 -cf "$target/$name.tar.zst" -C "$work" "$name"
