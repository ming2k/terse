#!/bin/sh
# Register a built Terse binary with the current user's Linux desktop.
# Requires ImageMagick 7 and desktop-file-utils.
# Usage: scripts/install-desktop.sh target/release/terse
set -eu

binary=$(realpath "${1:?Pass the path to the built terse executable}")
if [ ! -f "$binary" ] || [ ! -x "$binary" ]; then
    echo "Not an executable: $binary" >&2
    exit 1
fi
assets=$(dirname "$0")/../crates/terse-app/assets
data=${XDG_DATA_HOME:-"$HOME/.local/share"}
icons=$data/icons/hicolor
id=com.hihusky.terse

# Match the Wayland app_id and support both raster and SVG icon loaders.
install -Dm644 "$assets/icons/$id.svg" "$icons/scalable/apps/$id.svg"
for size in 16 24 32 48 64 128 256 512; do
    dest=$icons/${size}x${size}/apps
    mkdir -p "$dest"
    magick "$assets/icons/$id.png" -resize "${size}x${size}" "$dest/$id.png"
done
# Escape reserved characters in a quoted desktop entry Exec argument.
exec_path=$(printf '%s' "$binary" | sed 's/[\\"$`]/\\&/g; s/\\/\\\\/g; s/%/%%/g')
desktop-file-install --dir="$data/applications" --set-key=Exec \
    --set-value="\"$exec_path\"" "$assets/$id.desktop"
touch "$icons"
if command -v gtk4-update-icon-cache >/dev/null; then
    gtk4-update-icon-cache -q -t "$icons"
fi
