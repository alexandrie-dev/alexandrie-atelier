#!/bin/sh
# Растры эмблемы Atelier из apps/hoh-desktop/icons/icon.svg. Нужны librsvg
# (rsvg-convert или gdk-pixbuf-thumbnailer), ImageMagick (convert) и icotool.
# Фильтр Lanczos, альфа сохраняется; на каждый размер показа — файлы 1×/1.5×/2×/3× (image-set / srcset).
# Запуск из корня дерева: sh ui/scripts/emblem-assets.sh
set -eu
SRC=ui/src/assets/emblem-a.webp
OUT=ui/src/assets
ICONS=apps/hoh-desktop/icons
# Встроенный в ImageMagick MSVG теряет градиенты эмблемы.
raster=$(mktemp)
trap 'rm -f "$raster"' EXIT
if command -v rsvg-convert >/dev/null 2>&1; then
  rsvg-convert -o "$raster" "$ICONS/icon.svg"
else
  gdk-pixbuf-thumbnailer -s 1024 "$ICONS/icon.svg" "$raster"
fi
convert "$raster" -define webp:lossless=true "$SRC"
# имя ширина высота (размер показа в CSS px) резкость
sets() { cat <<'LIST'
splash 200 216 0
hero 108 116 0
chat 96 104 0
brand 32 34 0.5
fav 32 34 0
notch 28 30 0.4
notchs 20 22 0.4
LIST
}
sets | while read -r name w h sharp; do
  for s in 1 1.5 2 3; do
    pw=$(awk "BEGIN{printf \"%d\", $w*$s+0.5}"); ph=$(awk "BEGIN{printf \"%d\", $h*$s+0.5}")
    tag=$(echo "$s" | sed 's/\.//')
    unsharp=""; [ "$sharp" != 0 ] && unsharp="-unsharp 0x0.6+$sharp+0"
    # shellcheck disable=SC2086
    convert "$SRC" -alpha on -filter Lanczos -resize "${pw}x${ph}" $unsharp -background none -gravity center -extent "${pw}x${ph}" \
      -define png:exclude-chunk=all "$OUT/emblem-$name-${tag}x.png"
  done
done
# Эмблема общей оболочки использует собственные размеры srcset.
for size in 22x24 45x48; do
  convert "$SRC" -alpha on -filter Lanczos -resize "$size" -background none -gravity center -extent "$size" \
    -define png:exclude-chunk=all "$OUT/emblem-${size#*x}.png"
done
# Значки окна: квадрат с прозрачными углами, эмблема по центру с полем 5 %.
for n in 32 48 64 128 256 512; do
  inner=$(awk "BEGIN{printf \"%d\", $n*0.90+0.5}")
  convert "$SRC" -alpha on -filter Lanczos -resize "${inner}x${inner}" -background none -gravity center -extent "${n}x${n}" \
    -define png:exclude-chunk=all "PNG32:$ICONS/${n}x${n}.png"
done
cp "$ICONS/256x256.png" "$ICONS/icon.png"
icotool -c -o "$ICONS/icon.ico" \
  -r "$ICONS/32x32.png" -r "$ICONS/48x48.png" -r "$ICONS/64x64.png" \
  -r "$ICONS/128x128.png" -r "$ICONS/256x256.png"
