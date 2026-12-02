#!/bin/sh
# Downloads the conformance scenarios of the nice-protocol commit named in SPEC_COMMIT into target/spec/.
set -eu
cd "$(dirname "$0")/.."
commit=$(cat SPEC_COMMIT)
dest=target/spec/$commit
[ -d "$dest/conformance/scenarios" ] && exit 0
mkdir -p "$dest"
curl -fsSL "https://github.com/JGJP/nice-protocol/archive/$commit.tar.gz" |
  tar -xz -C "$dest" --strip-components=1 "nice-protocol-$commit/conformance"
