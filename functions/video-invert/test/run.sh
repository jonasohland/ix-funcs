#!/usr/bin/env bash
# Runs two chained instances of video-invert on each GPU node.
#
# test-pattern writes a pattern. The flow after the first instance must have the inverted
# pattern, and the flow after the second one the original pattern. mock-control-plane sends the
# config, the connections and the parameters to both instances.
set -euo pipefail
cd "$(dirname "$0")"
root=$(realpath ../../..)

nodes=(ixdev-gpu0 ixdev-gpu1)
domain=be.riedel.live
builder=ix@ixdev0.$domain
namespace=ix-funcs-test

build() {
  nix build --no-link --print-out-paths --store "ssh-ng://$builder" --eval-store auto \
    "path:$root#packages.x86_64-linux.$1"
}

name() {
  nix eval --raw "path:$root#packages.x86_64-linux.$1" --apply 'i: "docker.io/${i.imageName}:${i.imageTag}"'
}

# import <image> <stream>: downloads the image once and sends it to the nodes that do not have it.
import() {
  local missing=() pids=() archive node
  for node in "${nodes[@]}"; do
    [[ -n $(ssh "ix@$node.$domain" sudo k3s ctr images ls -q "name==$1") ]] || missing+=("$node")
  done
  [[ ${#missing[@]} -gt 0 ]] || return 0
  archive=$(mktemp)
  ssh "$builder" "$2 2>/dev/null | gzip" >"$archive"
  for node in "${missing[@]}"; do
    ssh "ix@$node.$domain" 'gunzip | sudo k3s ctr images import -' <"$archive" &
    pids+=($!)
  done
  for pid in "${pids[@]}"; do wait "$pid"; done
  rm "$archive"
}

stream=$(build video-invert-image)
pattern_stream=$(build test-pattern-image)
image=$(name video-invert-image)
pattern_image=$(name test-pattern-image)
control_plane_stream=$(build mock-control-plane-image)
control_plane_image=$(name mock-control-plane-image)

import "$image" "$stream"
import "$pattern_image" "$pattern_stream"
import "$control_plane_image" "$control_plane_stream"

kubectl create namespace "$namespace" --dry-run=client -o yaml | kubectl apply -f -
kubectl -n "$namespace" delete pod -l app.kubernetes.io/name=video-invert-test --ignore-not-found

for node in "${nodes[@]}"; do
  sed "s|@NODE@|$node|; s|@IMAGE@|$image|; s|@PATTERN_IMAGE@|$pattern_image|; s|@CONTROL_PLANE_IMAGE@|$control_plane_image|" pod.yaml |
    kubectl -n "$namespace" apply -f -
done

status=0
for node in "${nodes[@]}"; do
  pod=video-invert-$node
  for _ in {1..75}; do
    phase=$(kubectl -n "$namespace" get pod "$pod" -o jsonpath='{.status.phase}')
    [[ $phase == Succeeded || $phase == Failed ]] && break
    sleep 1
  done
  echo "== $pod: $phase"
  kubectl -n "$namespace" logs "$pod" --all-containers --prefix || true
  codes=$(kubectl -n "$namespace" get pod "$pod" -o json | jq -r '
    [.status.initContainerStatuses[], .status.containerStatuses[]]
    | map("\(.name)=\(.state.terminated.exitCode)/\(.restartCount)") | sort | join(" ")')
  echo "exit codes/restarts: $codes"
  if [[ $codes == "control-plane=0/0 early-writer=0/0 first=0/0 inverted-once=0/0 inverted-twice=0/0 second=0/0 writer=0/0" ]] &&
    log=$(kubectl -n "$namespace" logs "$pod" -c first) &&
    [[ $log == *"of the input input is closed"*"the input input is connected"* ]] &&
    grep -q "DEBUG ix_native::gpu: created a stream" <<<"$log"; then
    echo "== $pod: PASS"
  else
    echo "== $pod: FAIL"
    status=1
  fi
done
exit "$status"
