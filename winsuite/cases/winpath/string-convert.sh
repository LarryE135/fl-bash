# @category: winpath
# @exit: 0
# @platform: windows
p='C:\Windows\System32'; echo "${p//\\//}"; q=/c/Users/x; d=${q:1:1}; echo "${d^^}:${q:2}"
