# @category: agent
# @exit: 0
# @platform: any
mkdir -p s; printf 'x\n# TODO: fix\n' > s/a.sh; printf 'TODO later\n' > s/b.txt; grep -rn "TODO" s | sort
