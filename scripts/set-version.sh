#!/usr/bin/env bash
# Sets the version everywhere it's written, for a release (docs/RELEASING.md):
#   Cargo.toml                       [workspace.package] version
#   crates/mpp-cli/Cargo.toml        the mpp-core dependency
#   crates/mpp-gui/Cargo.toml        the mpp-core dependency
#   crates/mpp-gui/tauri.conf.json   version
#   Cargo.lock                       mpp-core, mpp-cli, mpp-gui (updated by cargo)
#
#   scripts/set-version.sh           shows the versions and asks for the new one
#   scripts/set-version.sh 1.2.0     sets 1.2.0
set -euo pipefail
cd "$(dirname "$0")/.."

ws=Cargo.toml
cli=crates/mpp-cli/Cargo.toml
gui=crates/mpp-gui/Cargo.toml
tauri=crates/mpp-gui/tauri.conf.json
lock=Cargo.lock

workspace_version() { sed -n '/^\[workspace.package\]/,/^\[/s/^version *= *"\(.*\)"/\1/p' "$ws"; }
core_dependency() { sed -n 's/^mpp-core *= *{ *version *= *"\([^"]*\)".*/\1/p' "$1"; }
tauri_version() { sed -n 's/^  "version": *"\([^"]*\)".*/\1/p' "$tauri"; }
locked() { awk -v n="$1" '$0 == "name = \"" n "\"" { getline; gsub(/version = |"/, ""); print; exit }' "$lock"; }

show() {
  printf '  %-38s %s\n' \
    "$ws" "$(workspace_version)" \
    "$cli (mpp-core)" "$(core_dependency "$cli")" \
    "$gui (mpp-core)" "$(core_dependency "$gui")" \
    "$tauri" "$(tauri_version)" \
    "$lock (mpp-core)" "$(locked mpp-core)" \
    "$lock (mpp-cli)" "$(locked mpp-cli)" \
    "$lock (mpp-gui)" "$(locked mpp-gui)"
}

current=$(workspace_version)
echo "The version now:"
show
echo

new="${1:-}"
if [ -z "$new" ]; then
  IFS=. read -r major minor patch <<< "$current"
  suggested="$major.$minor.$((patch + 1))"
  read -r -p "New version [$suggested]: " new
  new="${new:-$suggested}"
fi
new="${new#v}"

if ! [[ "$new" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "\"$new\" isn't a version like 1.2.3 (no \"v\", no suffix)." >&2
  exit 1
fi
if [ "$new" != "$current" ] && [ "$(printf '%s\n%s\n' "$current" "$new" | sort -V | tail -1)" = "$current" ]; then
  read -r -p "$new is older than $current. Set it anyway? [y/N] " yes
  [[ "$yes" =~ ^[Yy] ]] || exit 1
fi

V="$new" perl -pi -e 'if (/^\[workspace\.package\]/../^\[(?!workspace\.package)/) { s/^version *= *"[^"]*"/version = "$ENV{V}"/ }' "$ws"
V="$new" perl -pi -e 's/^(mpp-core *= *\{ *version *= *)"[^"]*"/$1"$ENV{V}"/' "$cli" "$gui"
V="$new" perl -pi -e 's/^(  "version": *)"[^"]*"/$1"$ENV{V}"/' "$tauri"
# Brings Cargo.lock's entries for this project's own crates up to date, nothing else.
cargo update --workspace --offline --quiet 2>/dev/null || cargo update --workspace --quiet

echo "The version now:"
show
echo
wrong=0
for v in "$(workspace_version)" "$(core_dependency "$cli")" "$(core_dependency "$gui")" \
  "$(tauri_version)" "$(locked mpp-core)" "$(locked mpp-cli)" "$(locked mpp-gui)"; do
  [ "$v" = "$new" ] || wrong=1
done
if [ "$wrong" = 1 ]; then
  echo "Not every file says $new: check the list above." >&2
  exit 1
fi
echo "All set to $new. Commit these files, merge, then tag: git tag v$new && git push origin v$new"
git status --short -- "$ws" "$cli" "$gui" "$tauri" "$lock"
