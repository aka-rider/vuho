#!/usr/bin/env bash
# check-version.sh — the one definition of a releasable version string.
#
# Usage: ./scripts/check-version.sh VERSION      (VERSION without the leading "v")
#
# Strict MAJOR.MINOR.PATCH, optionally with a -prerelease suffix. No leading
# zeros, no 2-component "0.9", no trailing junk. Called by release.yml (macOS
# and Linux jobs) and by build-rpm.sh, so a malformed tag is rejected at the
# one place a human's typo enters the system, with one regex to maintain.

set -euo pipefail

VERSION="${1:?usage: check-version.sh VERSION}"

if ! [[ "$VERSION" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z.-]+)?$ ]]; then
  echo "error: '$VERSION' is not a MAJOR.MINOR.PATCH version (tag as e.g. v0.9.0)." >&2
  exit 1
fi
