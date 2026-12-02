# @category: coreutils
# @exit: 0
# @platform: any
X=1 env -u X sh -c 'echo "[${X-}]"' 2>/dev/null || X=1 env -u X printenv X; echo rc=$?
