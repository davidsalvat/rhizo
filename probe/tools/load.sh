# load.sh: which part of loading Bun's image takes the host's time. In the
# checkout; each build with other crates optimized, on the same machine.
T=$(dirname "$0"); O=$RUNNER_TEMP/bins; mkdir -p "$O"
cfg() { for c in $1; do echo "--config profile.dev.package.$c.opt-level=3"; done; }
GZ="miniz_oxide adler2 simd-adler32 crc32fast flate2"
i=0
for v in "none:" "gzip:$GZ" "sha:sha2" "both:$GZ sha2" "all:"; do
  n=${v%%:*}; rm -rf target; s=$(date +%s.%N)
  if [ $n = all ]; then cargo build -q -p rhizo-cli --config 'profile.dev.package."*".opt-level=3'; else cargo build -q -p rhizo-cli $(cfg "${v#*:}"); fi
  echo "BUILD $n $(echo "$(date +%s.%N) - $s" | bc)"; cp target/debug/rhizo "$O/$n"
done
python3 "$T/fake.py" & F=$!; trap 'kill $F' EXIT; sleep 1
C="chat --llm http://127.0.0.1:18434 --model f --tools bun --yes"
for round in 0 1 2 3; do for n in none gzip sha both all; do
  S=$RUNNER_TEMP/st; R=$O/$n; "$R" --state "$S" up --memory 1024 </dev/null 2>&1 | tail -1 | cut -c1-60
  echo "ROUND $round $n $(python3 "$T/term.py" "$R" "$S" "$C" "/exit" | grep -o 'Bun is ready as template 2 after [0-9.]* .s')"
  "$R" --state "$S" down </dev/null >/dev/null 2>&1
done; done
