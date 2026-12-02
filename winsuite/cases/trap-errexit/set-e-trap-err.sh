# @category: trap-errexit
# @exit: 1
# @platform: any
set -eE; trap 'echo trapped' ERR; f(){ false; }; f; echo never
