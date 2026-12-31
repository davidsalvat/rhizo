# looks.sh: the CPU time of copies of the tools' cell that get no channel
T=$(cd "$(dirname "$0")" && pwd); S=$RUNNER_TEMP/st
python3 "$T/fake.py" & F=$!; trap 'kill $F' EXIT; sleep 1
cargo build -q -p rhizo-cli; cp target/debug/rhizo "$RUNNER_TEMP/r-new"
git checkout -q 5b6713f; cargo build -q -p rhizo-cli; cp target/debug/rhizo "$RUNNER_TEMP/r-old"
for l in python bun; do for v in old new; do
  r() { "$RUNNER_TEMP/r-$v" --state "$S" "$@" </dev/null 2>&1; }
  r up --memory 1536 | tail -1
  p=py; [ $l = bun ] && p=js
  python3 "$T/term.py" "$RUNNER_TEMP/r-$v" "$S" "chat --llm http://127.0.0.1:18434 --model f --tools $l --yes" "$p: 1" "/exit" | tail -1
  r ps; t=$(r ps | awk '/template/ {print $1; exit}'); echo "template $t"; r stats --json > /dev/null
  for k in 1 2 3 4 5; do
    out=$(r fork "$t" 1); c=$(echo "$out" | grep -oE '[0-9]+' | tail -1); echo "$out"; id=$(r ps | awk '!/template/ && $1 ~ /^[0-9]+$/ {n=$1} END {print n}')
    for w in 0.2 1 2; do sleep $w; echo "## $l $v copy $k after +$w s"; r stats "$id" --json; done
    r kill "$id"
  done
  r down | tail -1
done; done
