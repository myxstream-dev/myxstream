#!/usr/bin/env bash
set -euo pipefail

usage() {
  printf '%s\n' 'Usage: packaging/arch/build-from-checkout.sh [OUTPUT_DIR]' \
    'Build pacman packages from the current commit. By default, use' \
    'myxstream-packages beside the checkout.'
}

die() {
  printf 'build-from-checkout: %s\n' "$1" >&2
  exit 1
}

warn() {
  printf 'build-from-checkout: %s\n' "$1" >&2
}

# Copy Cargo's downloaded crates and registry index without replacing a file
# the destination already holds.
copy_crates() {
  local from="$1" to="$2" entry
  for entry in cache index; do
    [[ -d "$from/$entry" ]] || continue
    mkdir -p -- "$to/$entry" || return
    cp -a --reflink=auto --update=none -- "$from/$entry/." "$to/$entry/" || return
  done
}

require_command() {
  command -v "$1" >/dev/null || die "Missing command: $1"
}

recipe_version() {
  local field="$1" pattern="$2" assignment
  assignment="$(sed -n "/^[[:blank:]]*$field=/p")"
  [[ "$assignment" =~ ^$field=($pattern)$ ]] || die "Expected exactly one plain $field in PKGBUILD."
  printf '%s\n' "${BASH_REMATCH[1]}"
}

if (( $# > 1 )); then
  usage >&2
  exit 2
fi
case "${1-}" in
  -h|--help) usage; exit 0 ;;
  -*) usage >&2; exit 2 ;;
esac

user_id="$(id -u)" || die 'Could not determine the user ID.'
[[ "$user_id" != 0 ]] || die 'This script cannot run as root. Use an unprivileged account.'

require_command git
needs_checkout='This script needs a git checkout of the source.'
checkout="$(git -C "$(dirname -- "${BASH_SOURCE[0]}")" rev-parse --show-toplevel 2>/dev/null)" \
  || die "$needs_checkout"
for tool in makepkg sha256sum sed cp; do
  require_command "$tool"
done
if [[ -n "${CARGO_HOME:-}" ]]; then
  crate_cache="$CARGO_HOME/registry"
elif [[ -n "${HOME:-}" ]]; then
  crate_cache="$HOME/.cargo/registry"
else
  die 'Set HOME or CARGO_HOME to find the Cargo download cache.'
fi

commit="$(git -C "$checkout" rev-parse --verify HEAD)" || die 'The checkout needs a current commit.'
recipe_object="$commit:packaging/arch/PKGBUILD"
recipe="$(git -C "$checkout" cat-file blob "$recipe_object" 2>/dev/null)" || die "$needs_checkout"
number='(0|[1-9][0-9]*)'
pkgver="$(printf '%s\n' "$recipe" | recipe_version pkgver "$number\.$number\.$number")"
pkgrel="$(printf '%s\n' "$recipe" | recipe_version pkgrel '[1-9][0-9]*')"
placeholder="sha256sums=('UNRELEASED')"
[[ "$(printf '%s\n' "$recipe" | sed -n '/^[[:blank:]]*sha256sums=/p')" == "$placeholder" ]] \
  || die 'Expected exactly one UNRELEASED sha256sums line in PKGBUILD.'

short_commit="$(git -C "$checkout" rev-parse --short "$commit")" || die 'Could not abbreviate the commit ID.'
dirty=0
if git --no-optional-locks -C "$checkout" diff --quiet --no-ext-diff "$commit" --; then
  :
elif [[ $? == 1 ]]; then
  dirty=1
else
  die 'Could not check for uncommitted changes.'
fi

output="${1-${checkout%/*}/myxstream-packages}"
[[ -n "$output" ]] || die 'Name an output folder.'
[[ "$output" == /* ]] || output="$PWD/$output"
if [[ -e "$output" || -L "$output" ]]; then
  [[ -d "$output" && -r "$output" && -x "$output" ]] \
    || die 'Delete the output path or name another folder.'
  shopt -s dotglob nullglob
  entries=("$output"/*)
  (( ${#entries[@]} == 0 )) || die 'Delete the non-empty output folder or name another folder.'
else
  mkdir -- "$output" || die 'Could not create the output folder.'
fi
cd -P -- "$output" || die 'Could not enter the output folder.'

( set -o noclobber; git -C "$checkout" cat-file blob "$recipe_object" >PKGBUILD ) \
  || die 'Could not copy PKGBUILD from the current commit.'

source_dir="myxstream-$pkgver"
archive="$source_dir.tar.gz"
git -C "$checkout" archive --format=tar.gz --prefix="$source_dir/" --output="$PWD/$archive" "$commit" \
  || die 'Could not archive the current commit.'
checksum="$(sha256sum <"$archive")" || die 'Could not calculate the archive checksum.'
sed -i "s/^$placeholder\$/sha256sums=('${checksum%% *}')/" PKGBUILD \
  || die 'Could not update the archive checksum in PKGBUILD.'

printf 'Building myXstream %s-%s packages from commit %s.\n' "$pkgver" "$pkgrel" "$short_commit"
if (( dirty )); then
  printf '%s\n' 'Uncommitted changes are not included.'
fi

export BUILDDIR="$PWD" SRCDEST="$PWD" PKGDEST="$PWD"
# The recipe keeps its downloads in a Cargo folder of its own, so the user's
# Cargo settings stay out of the build. Start that folder from the user's
# Cargo download cache and add what the build downloads back to it, so the
# next build downloads only crates it has not seen.
build_cache="$PWD/src/cargo-home/registry"
copy_crates "$crate_cache" "$build_cache" \
  || warn 'Could not reuse the Cargo download cache. The build downloads every crate.'
build_status=0
makepkg --check --nosign || build_status=$?
copy_crates "$build_cache" "$crate_cache" \
  || warn 'Could not add the downloaded crates to the Cargo download cache.'
(( build_status == 0 )) || exit "$build_status"
package_list="$(makepkg --packagelist)" || die 'Could not list the built packages.'
packages=()
while IFS= read -r package; do
  [[ -f "$package" ]] || continue
  [[ "$package" == /* ]] || package="$PWD/${package#./}"
  packages+=("$package")
done <<<"$package_list"
(( ${#packages[@]} > 0 )) || die 'No listed package files were found.'

printf '%s\n' 'Packages built:'
printf '  %s\n' "${packages[@]}"
printf '%s\n' 'Install them with:'
printf '  sudo pacman -U'
printf ' %q' "${packages[@]}"
printf '\n'
