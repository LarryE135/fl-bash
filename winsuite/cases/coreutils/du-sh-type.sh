# @category: coreutils
# @exit: 0
# @platform: any
mkdir dd; head -c 4096 /dev/zero > dd/f; du -s --apparent-size --block-size=1 dd | cut -f1
