# @category: awk
# @exit: 0
# @platform: any
awk 'function max(a,b){return a>b?a:b} function fact(n){return n<=1?1:n*fact(n-1)} BEGIN{print max(3,7), fact(10)}' 
