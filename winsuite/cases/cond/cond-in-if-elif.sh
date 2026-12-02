# @category: cond
# @exit: 0
# @platform: any
for n in 5 15 25; do if [[ $n -lt 10 ]]; then echo small; elif [[ $n -lt 20 ]]; then echo mid; else echo big; fi; done
