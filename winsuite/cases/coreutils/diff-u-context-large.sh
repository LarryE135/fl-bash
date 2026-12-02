# @category: coreutils
# @exit: 0
# @platform: any
seq 1 30 > a; seq 1 30 | sed 's/^15$/X/; s/^28$/Y/' > b; diff -u a b | tail -n +3
