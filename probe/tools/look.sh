# look.sh: the first snippet of copies, by how long the tools' server waits
# between two looks for its channel, in Bun and in Python
T=$(cd "$(dirname "$0")" && pwd); S=$RUNNER_TEMP/st
python3 "$T/fake.py" & F=$!; trap 'kill $F' EXIT; sleep 1
for ms in 20 5 1 0.2; do
  sed -i "s/^        time.sleep(.*/        time.sleep($ms \/ 1000)/" cells/python/tools.py
  sed -i "s/^    await Bun.sleep(.*/    await Bun.sleep($ms);/" cells/bun/tools.js
  git diff | grep '^+ ' ; cargo build -q -p rhizo-cli; cp target/debug/rhizo "$RUNNER_TEMP/r-$ms"
done
for i in 1 2 3; do for ms in 20 5 1 0.2; do
  R=$RUNNER_TEMP/r-$ms; "$R" --state "$S" up --memory 1024 </dev/null 2>&1 | tail -1
  for l in python bun; do
    p=py; [ $l = bun ] && p=js
    C="chat --llm http://127.0.0.1:18434 --model f --tools $l --yes"
    for k in 0 1 2 3 4 5 6; do echo "## $l $ms chat $k"; python3 "$T/term.py" "$R" "$S" "$C" "$p: 6*7" "$p: 6*7" "/fork 1" "$p: 6*7" "$p: 6*7" "/exit"; done
  done
  "$R" --state "$S" down </dev/null 2>&1 | tail -1
done; done
