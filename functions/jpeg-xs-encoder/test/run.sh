#!/usr/bin/env bash
# Runs an instance of jpeg-xs-encoder on each GPU node.
#
# test-pattern writes a pattern and checks the packet flow. It does not decode the codestreams.
set -euo pipefail
cd "$(dirname "$0")"
source ../../../test/pods.sh

image=$(provide jpeg-xs-encoder)
pattern_image=$(provide test-pattern)
control_plane_image=$(provide mock-control-plane)

check() {
  local log
  log=$(kubectl -n "$namespace" logs "$1" -c encoder) || return
  [[ $log == *"created for 1920x1080 v210 with 777600 bytes for each frame, level of VSF TR-08"* ]]
}

prepare_namespace
run_pods jpeg-xs-encoder check \
  "s|@IMAGE@|$image|; s|@PATTERN_IMAGE@|$pattern_image|; s|@CONTROL_PLANE_IMAGE@|$control_plane_image|"
