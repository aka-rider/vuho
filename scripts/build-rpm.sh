#!/usr/bin/env bash
# build-rpm.sh — build the Vuho RPM from the committed tree.
#
# Usage: ./scripts/build-rpm.sh VERSION        (e.g. 1.1.0, no leading "v")
#
# One entry point for CI and for local runs; the RPM is written to dist/.
#
#   * Outside a container (your laptop, vekrona): re-runs itself inside
#     `podman run fedora:44`, so the build environment is the same one CI and
#     users have. Cargo's registry, the target dir and ort's ONNX Runtime
#     download live in the named volume `vuho-rpm-cache`, so a second run
#     only recompiles what changed.
#   * Inside a container (CI's `container: fedora:44`, or the re-exec above):
#     installs the BuildRequires, archives HEAD, runs rpmbuild.
#
# The source tarball is `git archive HEAD`, i.e. exactly the committed state —
# what a tag points at. A dirty working tree is therefore refused instead of
# being silently built without its changes: commit (or stash) first. The check
# runs on the host side; CI's checkout is clean by construction.

set -euo pipefail

VERSION="${1:?usage: build-rpm.sh VERSION}"
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
FEDORA_IMAGE="registry.fedoraproject.org/fedora:44"

"$REPO/scripts/check-version.sh" "$VERSION"

# RPM's Version cannot contain "-"; a pre-release would need the "~" spelling
# and a different asset name downstream. Not packaged until someone needs it.
if [[ "$VERSION" == *-* ]]; then
  echo "error: pre-release version '$VERSION' is not packaged as an RPM." >&2
  exit 1
fi

# Both podman and Docker (GitHub's `container:`) leave one of these markers.
if [[ ! -e /run/.containerenv && ! -e /.dockerenv ]]; then
  if [[ -n "$(git -C "$REPO" status --porcelain)" ]]; then
    echo "error: working tree is dirty; the RPM is built from HEAD only. Commit or stash first." >&2
    git -C "$REPO" status --short >&2
    exit 1
  fi
  exec podman run --rm \
    -v "$REPO:/src:Z" \
    -v vuho-rpm-cache:/cache \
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
mkdir -p "$CACHE" "$REPO/dist"

dnf -y install rpm-build rpmdevtools dnf-plugins-core git
# The container runs as a different uid than the checkout's owner.
git config --global --add safe.directory "$REPO"
dnf -y builddep "$SPEC" --define "vuho_version $VERSION"

mkdir -p "$TOPDIR/SOURCES"
git -C "$REPO" archive --prefix="vuho-$VERSION/" \
  -o "$TOPDIR/SOURCES/vuho-$VERSION.tar.gz" HEAD

# Cargo and ort (which downloads ONNX Runtime at build time) read these.
export CARGO_HOME="$CACHE/cargo"
export XDG_CACHE_HOME="$CACHE/xdg"

rpmbuild -bb "$SPEC" \
  --define "vuho_version $VERSION" \
  --define "vuho_target_dir $CACHE/target" \
  --define "_topdir $TOPDIR"

cp "$TOPDIR"/RPMS/*/*.rpm "$REPO/dist/"
ls -l "$REPO/dist"
