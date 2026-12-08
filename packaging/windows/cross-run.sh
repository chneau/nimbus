#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
docker run --rm --platform linux/amd64 \
  -v "$PWD":/src \
  -v nimbus-windows-cargo:/usr/local/cargo/registry \
  -v nimbus-windows-build:/build \
  nimbus-windows-cross bash packaging/windows/cross-build.sh
