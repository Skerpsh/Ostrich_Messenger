#!/bin/sh
# Writes latest.yml or latest-linux.yml, the list the Electron app's updater
# (electron-updater) reads, for the native app's files, so that installs
# of the Electron app update to the native one:
#   packaging/latest-yml.sh VERSION OUTPUT FILE...
# The first file is the one it names as "path" (the AppImage on Linux).
# The update is still installed only if the signed SHA256SUMS lists it
# (apps/desktop/verify-update.js).
set -eu

version=$1
output=$2
shift 2

sha512() {
    openssl dgst -sha512 -binary "$1" | openssl base64 -A
}

{
    echo "version: $version"
    echo "files:"
    for file in "$@"; do
        echo "  - url: $(basename "$file")"
        echo "    sha512: $(sha512 "$file")"
        echo "    size: $(wc -c < "$file" | tr -d ' ')"
    done
    echo "path: $(basename "$1")"
    echo "sha512: $(sha512 "$1")"
    echo "releaseDate: '$(date -u +%Y-%m-%dT%H:%M:%S.000Z)'"
} > "$output"
