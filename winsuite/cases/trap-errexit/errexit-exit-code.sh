# @category: trap-errexit
# @exit: 7
# @platform: any
set -e; f(){ return 7; }; f; echo no
