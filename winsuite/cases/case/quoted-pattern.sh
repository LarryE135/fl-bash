# @category: case
# @exit: 0
# @platform: any
x='*'; case abc in "$x") echo literal;; $x) echo glob;; esac; case '*' in "$x") echo lit2;; esac
