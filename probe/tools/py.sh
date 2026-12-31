# py.sh: times of `rhizo chat --tools python` in five VMs one after another, and
# the memory of a VM before and after, with and without the server's imports
T=$(cd "$(dirname "$0")" && pwd); S=$RUNNER_TEMP/st; R=$PWD/target/debug/rhizo
r() { timeout 600 "$R" --state "$S" "$@" </dev/null 2>&1; }
cargo build -q -p rhizo-cli
python3 "$T/fake.py" & F=$!; trap 'kill $F' EXIT; sleep 1
C="chat --llm http://127.0.0.1:18434 --model f --tools python --yes"; go() { python3 "$T/term.py" "$R" "$S" "$@"; echo; }
for i in 1 2 3 4 5; do
  echo "#### VM $i"; r up --memory 1024 | tail -1; r stats
  echo "## first chat"; go "$C" "py: 6*7" "py: 6*7" "py: n = 1; n" "/fork 1" "py: n += 1; n" "/switch 5" "py: n += 1; n" "/suspend"
  r kill 3; r stats
  for k in 1 2 3; do echo "## next chat $k"; go "$C" "py: 6*7" "py: 6*7" "/exit"; done
  echo "## resumed"; go "chat 5" "py: n += 1; n" "/exit"
  r stats; r ps; r down
done
echo "#### memory"
for v in imports none; do
  [ $v = none ] && { sed -i 's/^    for name in COMMON.split().*$/    for name in []:/' cells/python/tools.py; git diff --stat; cargo build -q -p rhizo-cli; }
  echo "## $v"; r up --memory 1024 | tail -1; r stats --json; go "$C" "/exit"; sleep 1; r ps; r stats --json
  go "$C" "py: import sqlite3, urllib.request; 1" "py: 2" "/exit"; r down
done
