# @category: cond
# @exit: 0
# @platform: any
[[ x1 =~ ([0-9]) ]]; [[ yy =~ ([0-9]) ]]; echo "n=${#BASH_REMATCH[@]}"
