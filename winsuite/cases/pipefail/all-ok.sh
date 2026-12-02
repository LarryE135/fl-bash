# @category: pipefail
# @exit: 0
# @platform: any
set -o pipefail; echo x | cat | wc -l; echo $?
