#!/usr/bin/env bash
# Runs two instances of video-mixer on each GPU node.
#
# The instance `mix` changes between two flat pictures with a mix, and this script calculates the color
# of each grain from its index. Its preview has an input whose writer ends, so it becomes black. The
# instance `cut` cuts to a picture with a pattern, and its output must be identical to it from the exact
# grain on.
set -euo pipefail
cd "$(dirname "$0")"
source ../../../test/pods.sh

pids=()
for package in video-mixer test-pattern mock-control-plane; do
  provide "$package" >"$work/$package" &
  pids+=($!)
done
for pid in "${pids[@]}"; do wait "$pid"; done

# Y, Cb and Cr.
a=(200 400 600)
b=(800 600 401)
end=16384
duration=500000000

# start <pod> <identity>: the time of the change in the schedule.
start() {
  kubectl -n "$namespace" logs "$1" -c control-plane |
    sed -n "s/.*$2: sending revision 1, times of the schedule: \[0, \([0-9]*\)\].*/\1/p"
}

# changed <pod> <container>: the first grain with the last picture.
changed() {
  kubectl -n "$namespace" logs "$1" -c "$2" | sed -n 's/^changed at the grain \([0-9]*\),.*/\1/p'
}

check_mix() {
  local time last count=0 index y cb cr amount component expected previous=
  time=$(start "$1" mix)
  last=$(changed "$1" check-mix)
  [[ -n $time && -n $last ]] || return
  while read -r _ index y cb cr; do
    [[ -z $previous || $index == $((previous + 1)) ]] || return
    previous=$index
    amount=$((((index * 20000000 - time) * end + duration / 2) / duration))
    expected=()
    for component in 0 1 2; do
      expected+=($(((a[component] * (end - amount) + b[component] * amount + end / 2) / end)))
    done
    if [[ "$y $cb $cr" != "${expected[*]}" ]]; then
      echo "the grain $index has $y $cb $cr instead of ${expected[*]}"
      return 1
    fi
    count=$((count + 1))
  done < <(kubectl -n "$namespace" logs "$1" -c check-mix | grep '^mixed ')
  echo "$count mixed grains have the expected color, the last one is $previous"
  # The first grain at or after the end.
  ((count >= 24 && last == previous + 1 && last == (time + duration + 19999999) / 20000000))
}

check() {
  local time change expected
  check_mix "$1" || return
  time=$(start "$1" cut)
  change=$(changed "$1" check-cut)
  [[ -n $time && -n $change ]] || return
  # The first grain at or after the time, at 50 grains per second.
  expected=$(((time + 19999999) / 20000000))
  echo "cut at the grain $change, expected $expected"
  [[ $change == "$expected" ]] || return
  kubectl -n "$namespace" logs "$1" -c mix | grep -q "input_d is used but has no picture"
}

join() {
  local IFS=,
  echo "$*"
}

prepare_namespace
run_pods video-mixer check \
  "s|@IMAGE@|$(<"$work/video-mixer")|; s|@PATTERN_IMAGE@|$(<"$work/test-pattern")|
  s|@CONTROL_PLANE_IMAGE@|$(<"$work/mock-control-plane")|; s|@A@|$(join "${a[@]}")|; s|@B@|$(join "${b[@]}")|"
