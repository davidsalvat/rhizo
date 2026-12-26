# Boots the in-kernel tests again and again: repeat.sh <kinds> <seconds> <test arguments>
kinds=$1 for=$2; shift 2
export RHIZO_TURNS=$kinds
ok=0; bad=0; n=0; end=$((SECONDS + for)); log=${LOG:-log}
while [ $SECONDS -lt $end ]; do
  n=$((n + 1)); from=$SECONDS
  if [ $n = 1 ]; then limit=600; else limit=${LIMIT:-150}; fi
  # PIN: every other boot with all of its host threads on one CPU.
  pin=; if [ -n "$PIN" ] && [ $((n % 2)) = 0 ]; then pin="taskset -c 2"; fi
  if $pin timeout -k 5 $limit cargo xtask --arch x86_64 test "$@" > "$log" 2>&1; then
    ok=$((ok + 1)); how=passed
  else
    bad=$((bad + 1)); how=failed
    grep -a '^PANIC\|^hist\|^look live\|^look entered\|^silent' "$log" > "$log.seen" || tail -n 5 "$log" > "$log.seen"
    cut -c1-6000 "$log.seen"
  fi
  echo "boot $n $how in $((SECONDS - from)) s; $(grep -a -o 'turn=[0-9]' "$log" | head -n 1)${pin:+ pinned}; passed $ok, failed $bad"
done
