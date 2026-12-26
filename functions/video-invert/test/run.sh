#!/usr/bin/env bash
# Runs two chained instances of video-invert on each GPU node.
#
# test-pattern writes a pattern. The flow after the first instance must have the inverted
# pattern, and the flow after the second one the original pattern. mock-control-plane sends the
# config, the connections and the parameters to both instances.
set -euo pipefail
cd "$(dirname "$0")"
source ../../../test/pods.sh

image=$(provide video-invert)
pattern_image=$(provide test-pattern)
control_plane_image=$(provide mock-control-plane)

check() {
  local log
  log=$(kubectl -n "$namespace" logs "$1" -c first) || return
  [[ $log == *"of the input input is closed"*"the input input is connected"* ]] &&
    grep -q "DEBUG ix_native::gpu: created a stream" <<<"$log"
}

prepare_namespace
run_pods video-invert check \
  "s|@IMAGE@|$image|; s|@PATTERN_IMAGE@|$pattern_image|; s|@CONTROL_PLANE_IMAGE@|$control_plane_image|"
