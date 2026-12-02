# @category: agent
# @exit: 0
# @platform: any
echo '{"name":"demo","port":8080}' > c.json; grep -o '"port":[0-9]*' c.json | cut -d: -f2
