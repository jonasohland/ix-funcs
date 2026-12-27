#!/usr/bin/env bash
# Runs an instance of multiviewer on each GPU node.
#
# Three flat sources with different sizes and rates are in tiles on a flat background picture. The colors
# of the tiles, borders and label boxes must be exact. A row of the table changes the tally and the alarm
# of input_1. Then the schedule moves all tiles, and this must happen at the exact grain. At the end,
# the writer of input_3 stops. Its tile keeps its color and gets "NO SIGNAL" at the first grain after
# the timeout.
set -euo pipefail
cd "$(dirname "$0")"
source ../../../test/pods.sh

pids=()
for package in multiviewer test-pattern mock-control-plane; do
  provide "$package" >"$work/$package" &
  pids+=($!)
done
for pid in "${pids[@]}"; do wait "$pid"; done

# Y, Cb and Cr of the sources and the background.
a=200,400,600
b=700,600,401
c=400,560,450
background=300,480,560
grey=502,512,512
red=250,409,960
white=940,512,512

# The assets are created on the builder, because this machine can have another architecture.
fonts=$(nix build --no-link --print-out-paths --store "ssh-ng://$builder" --eval-store auto \
  --inputs-from "path:$source" nixpkgs#legacyPackages.x86_64-linux.dejavu_fonts.minimal)
test_pattern=$(build test-pattern)/bin/test-pattern
mkdir "$work/assets"
ssh "$builder" "$test_pattern bundle /dev/stdout $fonts/share/fonts/truetype/DejaVuSans.ttf" >"$work/assets/font"
# An init container writes the same picture, because it is too large for a ConfigMap.
ssh "$builder" "$test_pattern picture /dev/stdout $background" >"$work/background"

# In Base64, as in the JSON format of protobuf.
sha256() {
  printf '%b' "$(sha256sum "$1" | head -c 64 | sed 's/../\\x&/g')" | base64
}

# The areas of a tile at <x> <y> with 960x540 pixels and a border of 8 pixels. A line of text has about 38
# lines of the picture.

border() {
  local x=$1 y=$2 color=$3
  echo "$x,$y,960,8=$color $x,$((y + 532)),960,8=$color $x,$y,8,540=$color $((x + 952)),$y,8,540=$color"
}

# text_box <x> <y> <color>: 32 lines of the box to the left and right of its text.
text_box() {
  echo "$(($1 + 8)),$2,200,32=$3 $(($1 + 752)),$2,200,32=$3"
}

# tile <x> <y> <color> <border> <box>: with a label.
tile() {
  echo "$(border "$1" "$2" "$4") $(($1 + 8)),$(($2 + 8)),944,480=$3 $(text_box "$1" $(($2 + 498)) "$5")"
}

# tile_b <x> <y>: the character in the center of its label is a full block, and a part of it is checked.
tile_b() {
  echo "$(tile "$1" "$2" $b $grey black) $(($1 + 474)),$(($2 + 506)),12,16=$white"
}

# tile_c <x> <y>: without a label.
tile_c() {
  echo "$(border "$1" "$2" $grey) $(($1 + 8)),$(($2 + 8)),944,524=$c"
}

# lost_tile_c <x> <y>: the box with "NO SIGNAL" is in the center.
lost_tile_c() {
  echo "$(border "$1" "$2" $grey) $(($1 + 8)),$(($2 + 8)),944,236=$c $(($1 + 8)),$(($2 + 296)),944,236=$c"
  text_box "$1" $(($2 + 254)) black
}

pictures=(
  "$(tile 0 0 $a $grey black) $(tile_b 960 0) $(tile_c 0 540) 960,540,960,540=$background"
  "$(tile 0 0 $a $red $red) $(tile_b 960 0) $(tile_c 0 540) 960,540,960,540=$background"
  "$(tile 960 540 $a $red $red) $(tile_b 0 0) $(tile_c 960 0) 0,540,960,540=$background"
  "$(tile 960 540 $a $red $red) $(tile_b 0 0) $(lost_tile_c 960 0) 0,540,960,540=$background"
)

# begin <log> <picture>: the first grain with the picture.
begin() {
  sed -n "s/^picture $2 begins at the grain \([0-9]*\),.*/\1/p" <<<"$1"
}

check() {
  local log time last layout lost expected
  time=$(kubectl -n "$namespace" logs "$1" -c control-plane |
    sed -n 's/.*sending revision 1, times of the schedule: \[0, \([0-9]*\)\].*/\1/p')
  last=$(kubectl -n "$namespace" logs "$1" -c writer-c | sed -n 's/.*time of the last one \([0-9]*\)$/\1/p')
  log=$(kubectl -n "$namespace" logs "$1" -c check) || return
  layout=$(begin "$log" 3)
  lost=$(begin "$log" 4)
  [[ -n $time && -n $last && -n $layout && -n $lost ]] || return
  # The first grain at or after the time, at 50 grains per second.
  expected=$(((time + 19999999) / 20000000))
  echo "new layout at the grain $layout, expected $expected"
  [[ $layout == "$expected" ]] || return
  # The first grain that is more than the timeout of 1 second after the last one of the source.
  expected=$(((last + 1000000000) / 20000000 + 1))
  echo "no signal at the grain $lost, expected $expected"
  [[ $lost == "$expected" ]]
}

prepare_namespace
# The font is too large for the annotation that `kubectl apply` writes without this option.
kubectl -n "$namespace" create configmap multiviewer-test --from-file="$work/assets" --dry-run=client -o yaml |
  kubectl apply --server-side -f -
script="s|@IMAGE@|$(<"$work/multiviewer")|; s|@PATTERN_IMAGE@|$(<"$work/test-pattern")|
  s|@CONTROL_PLANE_IMAGE@|$(<"$work/mock-control-plane")|; s|@A@|$a|; s|@B@|$b|; s|@C@|$c|; s|@BACKGROUND@|$background|
  s|@FONT_SHA256@|$(sha256 "$work/assets/font")|; s|@FONT_SIZE@|$(stat -c %s "$work/assets/font")|
  s|@BACKGROUND_SHA256@|$(sha256 "$work/background")|"
for index in "${!pictures[@]}"; do
  script+="; s|@PICTURE_$((index + 1))@|$(tr '\n' ' ' <<<"${pictures[index]}")|"
done
run_pods multiviewer check "$script"
