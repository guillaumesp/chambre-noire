#!/bin/sh
# Makes "Chambre noire.app" and its archive, on a Mac.
#
#   sh packaging/macos/bundle.sh PROGRAMS OUT [LICENCES-TIERCES.txt]
#
# PROGRAMS: folder of the three programs, such as target/release. The licences come from
# packaging/licences.py: an archive that is given to anybody must hold them.
#
# The signature is "ad hoc": Apple silicon refuses programs without any, but this one names
# nobody. macOS therefore asks the user before the first start.
set -eu

programs=$1
out=$2
licences=${3:-}
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
id=io.github.guillaumesp.chambre-noire
version=$(sed -n 's/^version = "\([0-9.]*\)"$/\1/p' "$root/Cargo.toml" | head -n 1)
[ -n "$version" ] || { echo "no version in Cargo.toml" >&2; exit 1; }

app="$out/Chambre noire.app"
archive="$out/chambre-noire-$version-macos-arm64.zip"
rm -rf "$app" "$archive"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"

sed "s/@VERSION@/$version/g" "$here/Info.plist" > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"

for p in chambre-noire chambre-noire-cli chambre-noire-mcp; do
    archs=$(lipo -archs "$programs/$p")
    [ "$archs" = arm64 ] || { echo "$p is for: $archs" >&2; exit 1; }
    cp "$programs/$p" "$app/Contents/MacOS/$p"
    chmod 755 "$app/Contents/MacOS/$p"
done

cp "$root/LICENSE" "$root/README.md" "$app/Contents/Resources/"
if [ -n "$licences" ]; then
    cp "$licences" "$app/Contents/Resources/LICENCES-TIERCES.txt"
else
    echo "WARNING: without LICENCES-TIERCES.txt, this archive must not be given to anybody" >&2
fi

icons=$(mktemp -d)
trap 'rm -rf "$icons"' EXIT
mkdir "$icons/icon.iconset"
for size in 16 32 128 256 512; do
    double=$((size * 2))
    sips -z $size $size "$here/icon.png" --out "$icons/icon.iconset/icon_${size}x${size}.png" > /dev/null
    sips -z $double $double "$here/icon.png" --out "$icons/icon.iconset/icon_${size}x${size}@2x.png" > /dev/null
done
iconutil -c icns "$icons/icon.iconset" -o "$app/Contents/Resources/icon.icns"

# From the inside out: the signature of the application covers everything else.
xattr -cr "$app"
codesign --force --sign - --identifier "$id.cli" "$app/Contents/MacOS/chambre-noire-cli"
codesign --force --sign - --identifier "$id.mcp" "$app/Contents/MacOS/chambre-noire-mcp"
codesign --force --sign - "$app"
codesign --verify --deep --strict --verbose=2 "$app"

ditto -c -k --keepParent "$app" "$archive"
# What the user gets once it is unpacked.
ditto -x -k "$archive" "$icons/unpacked"
codesign --verify --deep --strict "$icons/unpacked/Chambre noire.app"
echo "$archive"
shasum -a 256 "$archive"
