# @category: xargs
# @exit: 0
# @platform: any
printf 'a b\nc d\ne\n' | xargs -L1 echo line:
