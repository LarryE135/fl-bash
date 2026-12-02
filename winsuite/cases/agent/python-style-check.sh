# @category: agent
# @exit: 0
# @platform: any
printf 'def f():\n    return 1\n' > m.py; grep -n "def " m.py; awk 'length > 10' m.py
