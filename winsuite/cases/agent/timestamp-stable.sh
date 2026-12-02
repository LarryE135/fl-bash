# @category: agent
# @exit: 0
# @platform: any
d=$(TZ=UTC date -d @86400 +%F); echo "backup-$d.tar"
