# look.sh: the first snippet of copies in Bun and in Python, before ($1) and after
T=$(cd "$(dirname "$0")" && pwd); S=$RUNNER_TEMP/st
python3 "$T/fake.py" & F=$!; trap 'kill $F' EXIT; sleep 1
cargo build -q -p rhizo-cli; cp target/debug/rhizo "$RUNNER_TEMP/r-new"
git checkout -q 5b6713f; git log --oneline -1; cargo build -q -p rhizo-cli; cp target/debug/rhizo "$RUNNER_TEMP/r-old"
for i in 1 2 3; do for v in old new; do for l in python bun; do
  R=$RUNNER_TEMP/r-$v; "$R" --state "$S" up --memory 1024 </dev/null 2>&1 | tail -1
    p=py; [ $l = bun ] && p=js
    C="chat --llm http://127.0.0.1:18434 --model f --tools $l --yes"
    for k in 0 1 2 3 4 5 6; do echo "## $l $v chat $k"; python3 "$T/term.py" "$R" "$S" "$C" "$p: 6*7" "$p: 6*7" "/fork 1" "/switch $((k * 4 + 5))" "$p: 6*7" "$p: 6*7" "/exit"; done
    "$R" --state "$S" ps </dev/null | head -40
  "$R" --state "$S" down </dev/null 2>&1 | tail -1
done; done; done
