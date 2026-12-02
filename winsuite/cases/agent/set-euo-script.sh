# @category: agent
# @exit: 0
# @platform: any
set -euo pipefail
main() {
  local count=0
  for f in a b c; do count=$((count + 1)); done
  echo "processed $count"
}
main "$@"
