# @category: trap-errexit
# @exit: 0
# @platform: any
set -e; if false; then :; fi; false || echo handled; ! false; echo still
