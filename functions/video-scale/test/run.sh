#!/usr/bin/env bash
# Runs two instances of video-scale on each GPU node, one on the CPU and one on the GPU.
#
# Both have the same input and the same schedule with a crop. Their outputs must be identical, before
# and after the first grain with the crop.
set -euo pipefail
cd "$(dirname "$0")"
source ../../../test/pods.sh

image=$(provide video-scale)
pattern_image=$(provide test-pattern)
control_plane_image=$(provide mock-control-plane)

check() {
  local log time crop name last
  log=$(kubectl -n "$namespace" logs "$1" -c gpu) || return
  [[ $log == *"v210 on the GPU"* ]] || return
  log=$(kubectl -n "$namespace" logs "$1" -c control-plane) || return
  time=$(sed -n 's/.*gpu: sending revision 1, times of the schedule: \[0, \([0-9]*\)\].*/\1/p' <<<"$log")
  [[ -n $time ]] || return
  # The first grain at or after the time, at 50 grains per second.
  crop=$(((time + 19999999) / 20000000))
  for name in compare-large compare-small; do
    last=$(kubectl -n "$namespace" logs "$1" -c "$name" | sed -n 's/^compared 600 grains up to \([0-9]*\),.*/\1/p')
    [[ -n $last ]] || return
    echo "$name: compared the grains $((last - 599)) to $last, the crop begins at $crop"
    ((last - 599 < crop && crop < last)) || return
  done
}

prepare_namespace
run_pods video-scale check \
  "s|@IMAGE@|$image|; s|@PATTERN_IMAGE@|$pattern_image|; s|@CONTROL_PLANE_IMAGE@|$control_plane_image|"
