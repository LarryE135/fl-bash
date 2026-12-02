# @category: coreutils
# @exit: 0
# @platform: any
TZ=UTC date -d @0 +%Y-%m-%dT%H:%M:%S; date -u -d '2026-01-02 03:04:05' +%s
