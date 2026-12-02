# @category: trap-errexit
# @exit: 0
# @platform: any
set -e; f(){ local x=$(false); echo local-masks; }; f
