# @category: agent
# @exit: 0
# @platform: any
f=config.json; if [ -f "$f" ]; then echo exists; else echo "missing $f"; fi; echo '{}' > $f; [ -f "$f" ] && echo now-exists
