# @category: param
# @exit: 0
# @platform: any
PS9='x\$y'; echo "${PS9@P}" | tr -d '\n' | od -c | head -1
