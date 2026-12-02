# @category: scope
# @exit: 0
# @platform: any
trap 'echo parent' EXIT; ( echo child ); trap - EXIT; echo end
