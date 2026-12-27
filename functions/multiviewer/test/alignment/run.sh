#!/usr/bin/env bash
# Runs an instance of multiviewer with sources of different lateness on each GPU node.
#
# The grains of input_1 are written at their time, and those of input_2 60 ms later. Both change their color
# every two seconds, and this must happen in the same grain of the output. The grains of input_3 are 150 ms
# late, which is above the maximum of 100 ms. Its picture must be visible without delaying the others. The
# writer of input_4 stops but keeps its flow open. The output must have the delay of input_2.
set -euo pipefail
cd "$(dirname "$0")"
source ../../../../test/pods.sh

pids=()
for package in multiviewer test-pattern mock-control-plane; do
  provide "$package" >"$work/$package" &
  pids+=($!)
done
for pid in "${pids[@]}"; do wait "$pid"; done

a=(200,400,600 800,450,560)
b=(700,600,401 300,480,560)
c=400,560,450
d=600,440,500

fonts=$(nix build --no-link --print-out-paths --store "ssh-ng://$builder" --eval-store auto \
  --inputs-from "path:$source" nixpkgs#legacyPackages.x86_64-linux.dejavu_fonts.minimal)
test_pattern=$(build test-pattern)/bin/test-pattern
mkdir "$work/assets"
ssh "$builder" "$test_pattern bundle /dev/stdout $fonts/share/fonts/truetype/DejaVuSans.ttf" >"$work/assets/font"
font_sha256=$(printf '%b' "$(sha256sum "$work/assets/font" | head -c 64 | sed 's/../\\x&/g')" | base64)

# picture <0 or 1>: the text "NO SIGNAL" is in the center of the tile of input_4.
picture() {
  echo "0,0,960,540=${a[$1]} 960,0,960,540=${b[$1]} 0,540,960,540=$c" \
    "960,540,960,240=$d 960,840,960,240=$d 960,794,200,32=black"
}

check() {
  local log late delay
  log=$(kubectl -n "$namespace" logs "$1" -c multiviewer | sed 's/\x1b\[[0-9;]*m//g') || return
  late=$(sed -n 's/.*the input \(input_[0-9]*\) is too late.*/\1/p' <<<"$log" | sort -u | tr '\n' ' ')
  echo "late inputs: $late"
  [[ $late == "input_3 input_4 " ]] || return
  delay=$(sed -n 's/.*time of the index to start: median \([0-9]*\) us.*/\1/p' <<<"$log")
  echo "median delay: $delay us"
  [[ -n $delay ]] && ((delay >= 60000 && delay < 80000))
}

prepare_namespace
kubectl -n "$namespace" create configmap multiviewer-alignment-test --from-file="$work/assets" --dry-run=client \
  -o yaml | kubectl apply --server-side -f -
run_pods multiviewer-alignment check "s|@IMAGE@|$(<"$work/multiviewer")|
  s|@PATTERN_IMAGE@|$(<"$work/test-pattern")|; s|@CONTROL_PLANE_IMAGE@|$(<"$work/mock-control-plane")|
  s|@A1@|${a[0]}|; s|@A2@|${a[1]}|; s|@B1@|${b[0]}|; s|@B2@|${b[1]}|; s|@C@|$c|; s|@D@|$d|
  s|@FONT_SHA256@|$font_sha256|; s|@FONT_SIZE@|$(stat -c %s "$work/assets/font")|
  s|@PICTURE_1@|$(picture 0)|; s|@PICTURE_2@|$(picture 1)|"
