# blank.sh: blank memory backed at its first touch, 4 KiB, 32 KiB and 2 MiB at
# a time, against memory backed when it is asked for (a trial, not a proposal)
T=$(cd "$(dirname "$0")" && pwd); S=$RUNNER_TEMP/st
python3 "$T/fake.py" & F=$!; trap 'kill $F' EXIT; sleep 1
cargo build -q -p rhizo-cli; R=target/debug/rhizo
for g in base 0 2 4 8; do
  [ $g = 0 ] && { git apply "$T/../blank.patch" || exit 1; }
  RHIZO_GRAIN=8 RHIZO_LEAST=small RHIZO_PROMOTE=${g/base/0} $R --state "$S" up --memory 2048 </dev/null 2>&1 | tail -1; $R --state "$S" down </dev/null >/dev/null 2>&1
  cp target/x86_64-unknown-none/release/rhizo-kernel "$RUNNER_TEMP/k-$g"; sha256sum "$RUNNER_TEMP/k-$g"
done
JM='js: const t=performance.now(); const a=[]; for(let i=0;i<32;i++) a.push(Buffer.alloc(1<<20,1)); console.log("touch32", performance.now()-t)'
JO='js: const t=performance.now(); let o=[]; for(let i=0;i<200000;i++) o.push({a:i,b:[i]}); console.log("objects", performance.now()-t)'
PM='py: import time; t=time.perf_counter(); a=[b"\\1"*(1<<20) for _ in range(32)]; print("touch32", (time.perf_counter()-t)*1000)'
PO='py: import time; t=time.perf_counter(); o=[{"a":i,"b":[i]} for i in range(100000)]; print("objects", (time.perf_counter()-t)*1000)'
for n in 1 2 3; do for g in base 0 2 4 8; do for l in bun python; do
  r() { $R --state "$S" "$@" </dev/null 2>&1; }
  chat() { python3 "$T/term.py" "$R" "$S" "chat --llm http://127.0.0.1:18434 --model f --tools $l --yes" "$@" /exit; }
  echo "## round $n grain $g $l"; r up --kernel "$RUNNER_TEMP/k-$g" --memory 2048 | tail -1
  p=js one=$JM two=$JO; [ $l = python ] && p=py one=$PM two=$PO
  echo "# cold"; chat "$p: 1"; echo "# free after cold"; r stats
  for k in 1 2 3 4 5; do echo "# warm $k"; chat "$p: 1" "$p: 2"; done
  echo "# touch"; chat "$one" "$two"; chat "$two" "$one"
  ( sleep 6; echo "# free with 1 and 9 copies"; r stats; r ps ) &
  python3 - "$R" "$S" $l $p <<'P'
import subprocess, sys, time
r, s, l, p = sys.argv[1:]
c = subprocess.Popen([r, "--state", s, "chat", "--llm", "http://127.0.0.1:18434", "--model", "f", "--tools", l, "--yes"], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)
def say(t, w): c.stdin.write((t + "\n").encode()); c.stdin.flush(); time.sleep(w)
say(p + ": 1", 2); say("/fork 8", 8); say("/exit", 1); c.stdin.close(); c.wait()
P
  wait $! 2>/dev/null; r down | tail -1; tail -4 "$S/console.log"
done; done; done
