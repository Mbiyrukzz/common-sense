#!/bin/sh
# Makes the extension for VS Code, as a file that others can install: `editors/common-sense-<version>.vsix`.
#
# This needs npm, which gets the libraries, and the tool by Microsoft that packs all of it. `VSCE=vsce` takes one that is
# installed already.
set -eu
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
file="$PWD/editors/common-sense-$version.vsix"
rm -f "$file"

# What is only for tests stays out, and nothing is left in the project.
folder=$(mktemp -d)
trap 'rm -rf "$folder"' EXIT
cp -R editors/vscode/. "$folder"
rm -rf "$folder/node_modules"
cp LICENSE-MIT LICENSE-APACHE "$folder"
cd "$folder"
npm ci --ignore-scripts --omit=dev --no-audit --no-fund
${VSCE:-npx --yes @vscode/vsce@4.0.0} package "$version" --no-git-tag-version --no-update-package-json --skip-license --out "$file"
ls -l "$file"
