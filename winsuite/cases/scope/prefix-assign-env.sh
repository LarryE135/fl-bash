# @category: scope
# @exit: 0
# @platform: any
V=one env | grep '^V='; echo "[${V-}]"
