#!/bin/sh
# Builds the Linux packages from a release build of the app:
#   packaging/linux/build.sh VERSION BINARY OUT_DIR
# Run from apps/native. Makes Ostrich-Linux-VERSION.{deb,rpm,pacman,AppImage},
# the names the Electron app's releases had, so its updater finds them.
# Needs nfpm (go install github.com/goreleaser/nfpm/v2/cmd/nfpm@v2.43.0)
# and desktop-file-validate (desktop-file-utils) on PATH; appimagetool is
# downloaded and checked here.
set -eu

version=$1
binary=$(realpath "$2")
out=$(realpath -m "$3")
mkdir -p "$out"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

for kind in deb rpm pacman; do
    echo "$kind" > "$work/package-type.$kind"
done

sed -e "s|\${OSTRICH_VERSION}|$version|" -e "s|\${OSTRICH_BINARY}|$binary|" -e "s|\${OSTRICH_WORK}|$work|" \
    packaging/linux/nfpm.yaml > "$work/nfpm.yaml"
nfpm package --config "$work/nfpm.yaml" --packager deb --target "$out/Ostrich-Linux-$version.deb"
nfpm package --config "$work/nfpm.yaml" --packager rpm --target "$out/Ostrich-Linux-$version.rpm"
nfpm package --config "$work/nfpm.yaml" --packager archlinux --target "$out/Ostrich-Linux-$version.pacman"

# The AppImage: the program, its desktop file and icon. The libraries it
# uses (ALSA, fontconfig, freetype, xkbcommon) are on every desktop.
tool_url=https://github.com/AppImage/appimagetool/releases/download/1.9.0/appimagetool-x86_64.AppImage
tool_sha256=46fdd785094c7f6e545b61afcfb0f3d98d8eab243f644b4b17698c01d06083d1
curl -fsSL --retry 3 -o "$work/appimagetool" "$tool_url"
echo "$tool_sha256  $work/appimagetool" | sha256sum -c -
chmod +x "$work/appimagetool"
# The AppImage runtime is the start of appimagetool's own file (pinned by
# its hash above), not a second download.
offset=$(APPIMAGE_EXTRACT_AND_RUN=1 "$work/appimagetool" --appimage-offset)
head -c "$offset" "$work/appimagetool" > "$work/runtime"

app="$work/Ostrich.AppDir"
mkdir -p "$app/usr/bin"
install -m 755 "$binary" "$app/usr/bin/ostrich-desktop"
sed 's|^Exec=.*|Exec=ostrich-desktop %U|' packaging/linux/ostrich-desktop.desktop > "$app/ostrich-desktop.desktop"
cp crates/ostrich-desktop/assets/icon.png "$app/ostrich-desktop.png"
ln -s ostrich-desktop.png "$app/.DirIcon"
cat > "$app/AppRun" <<'RUN'
#!/bin/sh
exec "$(dirname "$(readlink -f "$0")")/usr/bin/ostrich-desktop" "$@"
RUN
chmod 755 "$app/AppRun"
ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$work/appimagetool" --no-appstream --runtime-file "$work/runtime" \
    "$app" "$out/Ostrich-Linux-$version.AppImage"

ls -l "$out"
