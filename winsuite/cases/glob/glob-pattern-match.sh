# @category: glob
# @exit: 0
# @platform: any
[[ abc == a* ]] && echo m1; [[ abc == "a*" ]] || echo m2; p='a*'; [[ abc == $p ]] && echo m3
