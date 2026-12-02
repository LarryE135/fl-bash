# @category: utf8
# @exit: 0
# @platform: any
s=你好你好; echo ${s/好/坏} ${s//好/!} ${s#你} ${s%好}
