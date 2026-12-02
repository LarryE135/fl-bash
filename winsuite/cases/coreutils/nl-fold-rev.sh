# @category: coreutils
# @exit: 0
# @platform: any
printf 'a\nb\n' | nl -ba | tr -s ' \t' ' '; echo abcdefghij | fold -w 4; echo abc | rev
