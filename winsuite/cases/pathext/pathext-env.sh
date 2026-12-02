# @category: pathext
# @exit: 0
# @platform: windows
[ -n "$PATHEXT" ] && echo has; case ";${PATHEXT^^};" in *";.CMD;"*) echo cmd-in-pathext;; esac
