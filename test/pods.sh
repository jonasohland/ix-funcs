# Functions for the tests of media functions in pods. The run.sh of each function includes this file.

nodes=(ixdev-gpu0 ixdev-gpu1)
domain=be.riedel.live
builder=ix@ixdev0.$domain
namespace=ix-funcs-test

# Without this, a failed command in $(...) does not end the script.
shopt -s inherit_errexit

# Is removed at the end of the script.
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Nix copies the complete directory of a flake to its store. This copy does not have the files that Git
# ignores, because target/ has several gigabytes.
source=$work/source
mkdir "$source"
(
  cd "$(dirname "${BASH_SOURCE[0]}")/.."
  git ls-files -z --cached --others --exclude-standard |
    while IFS= read -r -d '' file; do
      if [[ -e $file || -L $file ]]; then printf '%s\0' "$file"; fi
    done | tar --null --files-from=- --create
) | tar --extract --directory="$source"

build() {
  nix build --no-link --print-out-paths --store "ssh-ng://$builder" --eval-store auto \
    "path:$source#packages.x86_64-linux.$1"
}

# name <package>: the name of its image.
name() {
  nix eval --raw "path:$source#packages.x86_64-linux.$1-image" --apply 'i: "docker.io/${i.imageName}:${i.imageTag}"'
}

# import <image> <stream>: downloads the image once and sends it to the nodes that do not have it.
import() {
  local missing=() pids=() archive node pid
  for node in "${nodes[@]}"; do
    [[ -n $(ssh "ix@$node.$domain" sudo k3s ctr images ls -q "name==$1") ]] || missing+=("$node")
  done
  [[ ${#missing[@]} -gt 0 ]] || return 0
  # Several images can be imported at the same time.
  archive=$(mktemp "$work/image.XXXXXX")
  ssh "$builder" "$2 2>/dev/null | gzip" >"$archive"
  for node in "${missing[@]}"; do
    ssh "ix@$node.$domain" 'gunzip | sudo k3s ctr images import -' <"$archive" &
    pids+=($!)
  done
  for pid in "${pids[@]}"; do wait "$pid"; done
  rm "$archive"
}

# provide <package>: builds the image of the package, imports it and writes its name to stdout.
provide() {
  local stream image
  stream=$(build "$1-image")
  image=$(name "$1")
  import "$image" "$stream" >&2
  echo "$image"
}

prepare_namespace() {
  kubectl create namespace "$namespace" --dry-run=client -o yaml | kubectl apply -f -
}

# run_pods <test> <check> <sed script>: starts the pod <test>-<node> from pod.yaml on each node, waits
# for its end and writes its log. All containers must end with 0 and without a restart. Then
# `<check> <pod>` checks the log. The sed script replaces the names in pod.yaml, except @NODE@.
run_pods() {
  local test=$1 check=$2 script=$3 status=0 node pod phase codes
  # An exit code or a number of restarts that is not 0.
  local bad='=([^0]|0[^/]|0/[^0])'
  kubectl -n "$namespace" delete pod -l "app.kubernetes.io/name=$test-test" --ignore-not-found
  for node in "${nodes[@]}"; do
    sed "s|@NODE@|$node|; $script" pod.yaml | kubectl -n "$namespace" apply -f -
  done
  for node in "${nodes[@]}"; do
    pod=$test-$node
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
    if [[ $phase == Succeeded && ! $codes =~ $bad ]] && "$check" "$pod"; then
      echo "== $pod: PASS"
    else
      echo "== $pod: FAIL"
      status=1
    fi
  done
  return "$status"
}
