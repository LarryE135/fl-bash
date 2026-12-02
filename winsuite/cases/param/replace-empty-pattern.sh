# @category: param
# @exit: 0
# @platform: any
s=abc; echo "${s//}" "${s/#/^}" "${s/%/$}"
