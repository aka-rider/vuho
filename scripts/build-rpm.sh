#!/usr/bin/env bash
# build-rpm.sh — build the Vuho RPM from the committed tree.
#
# Usage: ./scripts/build-rpm.sh VERSION        (e.g. 1.1.0, no leading "v")
#
# One entry point for CI and for local runs; the RPM is written to dist/.
#
#   * Outside a container (your laptop, vekrona): archives HEAD on the host,
#     then re-runs itself inside `podman run fedora:44`, so the build
#     environment is the same one CI and users have. Cargo's registry, the
#     target dir and ort's ONNX Runtime download live in the named volume
#     `vuho-rpm-cache`, so a second run only recompiles what changed. The
#     container is capped at VUHO_RPM_MEMORY (default 8g) and cargo at
#     CARGO_BUILD_JOBS (default 6), so the build cannot take the host down.
#   * Inside a container (CI's `container: fedora:44`, or the re-exec above):
#     installs the BuildRequires and runs rpmbuild.
#
# The source tarball is `git archive HEAD`, i.e. exactly the committed state —
# what a tag points at. A dirty working tree is therefore refused instead of
# being silently built without its changes: commit (or stash) first. The
# archive is made on the host because a git worktree's `.git` file points
# outside the directory the container sees; CI's checkout is clean and has git
# inside the container, so there the script archives for itself.

set -euo pipefail

VERSION="${1:?usage: build-rpm.sh VERSION}"
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
FEDORA_IMAGE="registry.fedoraproject.org/fedora:44"
# Resource caps, overridable from the environment. The Rust build of vuho-ui
# (gpui, wgpu, ort) is memory hungry: uncapped it has OOM-killed a 16 GB host.
# The container is capped as a whole, cargo's parallelism separately.
RPM_MEMORY="${VUHO_RPM_MEMORY:-8g}"
RPM_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"

"$REPO/scripts/check-version.sh" "$VERSION"

# RPM's Version cannot contain "-"; a pre-release would need the "~" spelling
# and a different asset name downstream. Not packaged until someone needs it.
if [[ "$VERSION" == *-* ]]; then
  echo "error: pre-release version '$VERSION' is not packaged as an RPM." >&2
  exit 1
fi

archive_head() {
  git -C "$REPO" archive --prefix="vuho-$VERSION/" -o "$1" HEAD
}

# Both podman and Docker (GitHub's `container:`) leave one of these markers.
if [[ ! -e /run/.containerenv && ! -e /.dockerenv ]]; then
  if [[ -n "$(git -C "$REPO" status --porcelain)" ]]; then
    echo "error: working tree is dirty; the RPM is built from HEAD only. Commit or stash first." >&2
    git -C "$REPO" status --short >&2
    exit 1
  fi
  mkdir -p "$REPO/dist"
  archive_head "$REPO/dist/vuho-$VERSION.tar.gz"
  exec podman run --rm \
    --memory="$RPM_MEMORY" \
    -e "CARGO_BUILD_JOBS=$RPM_BUILD_JOBS" \
    -v "$REPO:/src:Z" \
    -v vuho-rpm-cache:/cache \
    -e "VUHO_SOURCE_TARBALL=/src/dist/vuho-$VERSION.tar.gz" \
    "$FEDORA_IMAGE" \
    /src/scripts/build-rpm.sh "$VERSION"
fi

if [[ ! -f /etc/fedora-release ]]; then
  echo "error: the RPM is built on Fedora (dnf, rpmbuild); this container is not Fedora." >&2
  exit 1
fi

SPEC="$REPO/packaging/rpm/vuho.spec"
TOPDIR="$(mktemp -d)"
CACHE=/cache
mkdir -p "$CACHE" "$REPO/dist" "$TOPDIR/SOURCES"

dnf -y install rpm-build rpmdevtools dnf-plugins-core git
dnf -y builddep "$SPEC" --define "vuho_version $VERSION"

if [[ -n "${VUHO_SOURCE_TARBALL:-}" ]]; then
  cp "$VUHO_SOURCE_TARBALL" "$TOPDIR/SOURCES/vuho-$VERSION.tar.gz"
else
  # The container runs as a different uid than the checkout's owner.
  git config --global --add safe.directory "$REPO"
  archive_head "$TOPDIR/SOURCES/vuho-$VERSION.tar.gz"
fi

# Cargo and ort (which downloads ONNX Runtime at build time) read these.
export CARGO_HOME="$CACHE/cargo"
export XDG_CACHE_HOME="$CACHE/xdg"
# Set by the re-exec above; in CI (no re-exec) this is where the default applies.
export CARGO_BUILD_JOBS="$RPM_BUILD_JOBS"

rpmbuild -bb "$SPEC" \
  --define "vuho_version $VERSION" \
  --define "vuho_target_dir $CACHE/target" \
  --define "_topdir $TOPDIR"

cp "$TOPDIR"/RPMS/*/*.rpm "$REPO/dist/"
ls -l "$REPO/dist"
