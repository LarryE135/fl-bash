# @category: find
# @exit: 0
# @platform: any
mkdir s; head -c 2000 /dev/zero > s/big; echo x > s/small; find s -size +1k
