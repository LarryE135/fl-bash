# @category: glob
# @exit: 0
# @platform: any
touch "sp a.txt" "sp b.txt"; for f in sp*; do echo "[$f]"; done
