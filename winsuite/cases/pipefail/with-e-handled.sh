# @category: pipefail
# @exit: 0
# @platform: any
set -eo pipefail; if ! echo a | grep -q b; then echo nomatch; fi; echo end
