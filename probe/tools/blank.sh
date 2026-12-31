# blank.sh: Python's figures between two kernels that leave nothing of Python
# blank, with free pages reported to the host and without
T=$(cd "$(dirname "$0")" && pwd); S=$RUNNER_TEMP/st
python3 "$T/fake.py" & F=$!; trap 'kill $F' EXIT; sleep 1
cargo build -q -p rhizo-cli; cp target/debug/rhizo "$RUNNER_TEMP/r-on"; R=$RUNNER_TEMP/r-on
for g in base both; do
  [ $g = both ] && { git apply "$T/../blank.patch" || exit 1; }
  RHIZO_GRAIN=8 RHIZO_LEAST=$g $R --state "$S" up --memory 2048 </dev/null 2>&1 | tail -1; $R --state "$S" down </dev/null >/dev/null 2>&1
  cp target/x86_64-unknown-none/release/rhizo-kernel "$RUNNER_TEMP/k-$g"; sha256sum "$RUNNER_TEMP/k-$g"
done
git checkout -q -f .; python3 "$T/../noballoon.py" . || exit 1
cargo build -q -p rhizo-cli; cp target/debug/rhizo "$RUNNER_TEMP/r-off"
one='py: import time; t=time.perf_counter(); a=[b"\\1"*(1<<20) for _ in range(32)]; print("touch32", (time.perf_counter()-t)*1000)'
two='py: import time; t=time.perf_counter(); o=[{"a":i,"b":[i]} for i in range(100000)]; print("objects", (time.perf_counter()-t)*1000)'
for n in 1 2 3; do for b in on off; do for g in base both; do
  R=$RUNNER_TEMP/r-$b
  echo "## round $n report $b kernel $g"; $R --state "$S" up --kernel "$RUNNER_TEMP/k-$g" --memory 2048 </dev/null 2>&1 | tail -1
  for k in 1 2 3 4 5; do echo "# chat $k"
    python3 "$T/term.py" "$R" "$S" "chat --llm http://127.0.0.1:18434 --model f --tools python --yes" "$one" "$two" /exit
  done; grep -i balloon "$S/console.log"; $R --state "$S" down </dev/null 2>&1 | tail -1
done; done; done
