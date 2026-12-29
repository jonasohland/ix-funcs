#!/usr/bin/env bash
# Runs jpeg-xs-encoder and jpeg-xs-decoder in one pod on each GPU node.
#
# test-pattern compares the decoded grains with those at the input of the encoder. With 20 bits per pixel, the
# differences are small although the pattern is noise.
set -euo pipefail
cd "$(dirname "$0")"
source ../../../test/pods.sh

image=$(provide jpeg-xs-decoder)
encoder_image=$(provide jpeg-xs-encoder)
pattern_image=$(provide test-pattern)
control_plane_image=$(provide mock-control-plane)

check() {
  local log
  log=$(kubectl -n "$namespace" logs "$1" -c decoder) || return
  [[ $log == *"created for 1920x1080 v210 with up to 5184000 bytes for each frame"* && $log != *"cannot decode"* ]]
}

prepare_namespace
run_pods jpeg-xs-decoder check \
  "s|@IMAGE@|$image|; s|@ENCODER_IMAGE@|$encoder_image|; s|@PATTERN_IMAGE@|$pattern_image|; s|@CONTROL_PLANE_IMAGE@|$control_plane_image|"
