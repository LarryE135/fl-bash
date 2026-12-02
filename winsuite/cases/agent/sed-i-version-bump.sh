# @category: agent
# @exit: 0
# @platform: any
echo '{"version": "1.2.3"}' > package.json; sed -i -E 's/"version": "([0-9]+)\.([0-9]+)\.([0-9]+)"/"version": "\1.\2.4"/' package.json; cat package.json
