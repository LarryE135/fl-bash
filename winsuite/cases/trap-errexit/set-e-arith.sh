# @category: trap-errexit
# @exit: 1
# @platform: any
set -e; i=0; ((i++)) || true; echo $i; ((i++)); echo $i; ((i=0)); echo never
