# @category: trap-errexit
# @exit: 0
# @platform: any
set -euo pipefail; [[ $- == *e* ]] && echo e; [[ $- == *u* ]] && echo u; set -o | grep -E '^pipefail' | tr -s ' \t' ' ' 
