# @category: trap-errexit
# @exit: 0
# @platform: any
set -e; f(){ false; echo in-f-after; }; f || echo f-failed; echo end
