# @category: coreutils
# @exit: 0
# @platform: any
seq 1 10 | head -n 3; seq 1 10 | tail -n 2; seq 1 10 | tail -n +9; seq 1 10 | head -n -8
