# @category: param
# @exit: 0
# @platform: any
s="   hi there  "; s="${s#"${s%%[![:space:]]*}"}"; s="${s%"${s##*[![:space:]]}"}"; echo "[$s]"
