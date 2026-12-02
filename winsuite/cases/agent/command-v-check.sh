# @category: agent
# @exit: 0
# @platform: any
if command -v nonexistent_tool_zz >/dev/null 2>&1; then echo has; else echo "tool not found"; fi; command -v echo
