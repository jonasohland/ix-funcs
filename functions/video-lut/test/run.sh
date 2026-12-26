#!/usr/bin/env bash
# Runs two instances of video-lut on each GPU node.
#
# The instance `change` has two LUTs that each have one color. A scheduled parameter set selects the
# second LUT, and its color must begin at the exact grain. The instance `identity` has a LUT that
# changes nothing, so its output must be identical to its input.
set -euo pipefail
cd "$(dirname "$0")"
source ../../../test/pods.sh

image=$(provide video-lut)
pattern_image=$(provide test-pattern)
control_plane_image=$(provide mock-control-plane)

luts=$work/luts
mkdir "$luts"

# The bytes of a 32-bit float.
zero='\0\0\0\0'
quarter='\0\0\200\076'
half='\0\0\0\077'
three_quarters='\0\0\100\077'
one='\0\0\200\077'

# Each LUT has the size 2, so it has 8 entries. The expected YCbCr values are in pod.yaml.
for _ in {1..8}; do printf '%b' "$quarter$quarter$quarter$zero"; done >"$luts/first"
for _ in {1..8}; do printf '%b' "$three_quarters$quarter$half$zero"; done >"$luts/second"
for b in "$zero" "$one"; do
  for g in "$zero" "$one"; do
    for r in "$zero" "$one"; do printf '%b' "$r$g$b$zero"; done
  done
done >"$luts/identity"

# In Base64, as in the JSON format of protobuf.
sha256() {
  printf '%b' "$(sha256sum "$luts/$1" | head -c 64 | sed 's/../\\x&/g')" | base64
}

check() {
  local log time change expected
  log=$(kubectl -n "$namespace" logs "$1" -c control-plane) || return
  time=$(sed -n 's/.*change: sending revision 2, times of the schedule: \[0, \([0-9]*\)\].*/\1/p' <<<"$log")
  change=$(kubectl -n "$namespace" logs "$1" -c check-change | sed -n 's/^changed at the grain \([0-9]*\),.*/\1/p')
  [[ -n $time && -n $change ]] || return
  # The first grain at or after the time, at 50 grains per second.
  expected=$(((time + 19999999) / 20000000))
  echo "changed at the grain $change, expected $expected"
  [[ $change == "$expected" ]]
}

prepare_namespace
kubectl -n "$namespace" create configmap video-lut-test --from-file="$luts" --dry-run=client -o yaml |
  kubectl apply -f -
run_pods video-lut check \
  "s|@IMAGE@|$image|; s|@PATTERN_IMAGE@|$pattern_image|; s|@CONTROL_PLANE_IMAGE@|$control_plane_image|
  s|@FIRST@|$(sha256 first)|; s|@SECOND@|$(sha256 second)|; s|@IDENTITY@|$(sha256 identity)|"
