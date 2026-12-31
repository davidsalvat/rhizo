# go.sh RHIZO: times of `rhizo chat --tools bun` in five VMs one after another
R=$1; S=$RUNNER_TEMP/st; T=$(dirname "$0"); r() { timeout 600 "$R" --state "$S" "$@" </dev/null 2>&1; }
python3 "$T/fake.py" & F=$!; trap 'kill $F' EXIT; sleep 1
C="chat --llm http://127.0.0.1:18434 --model f --tools bun --yes"; go() { python3 "$T/term.py" "$R" "$S" "$@"; echo; }
for i in 1 2 3 4 5; do
  echo "#### VM $i"; r up --memory 1024 | tail -1
  echo "## first chat"; go "$C" "js: 6*7" "js: 6*7" "js: let n = 1; n" "/fork 1" "js: ++n" "/switch 5" "js: ++n" "/suspend"
  r kill 3
  for k in 1 2 3; do echo "## next chat $k"; go "$C" "js: 6*7" "js: 6*7" "/exit"; done
  echo "## resumed"; go "chat 5" "js: ++n" "/exit"
  r stats; r down
done
