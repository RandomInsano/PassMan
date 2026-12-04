#!/usr/bin/env bash
# Tags the current commit for release and pushes the tag: tools/release.sh 1.2.0 (or 1.2.0-rc1 for a
# pre-release). Push main and let CI pass first: the release workflow only builds a tag whose
# commit CI passed (if it was still running, re-run the Release job once CI is green).
set -euo pipefail
version=${1:?usage: tools/release.sh VERSION (e.g. 1.2.0)}
version=${version#v}
git tag -a "v$version" -m "pass_man $version"
git push origin "v$version"
