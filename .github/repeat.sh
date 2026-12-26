# Boots the in-kernel tests again and again: repeat.sh <kinds> <seconds> <test arguments>
kinds=$1 for=$2; shift 2
export RHIZO_TURNS=$kinds
ok=0; bad=0; n=0; end=$((SECONDS + for)); log=${LOG:-log}
pinned() {
  while sleep 0.2; do
    [ -n "$(cat /tmp/pin)" ] || continue
    for t in $(grep -l '^fc_vcpu' /proc/[0-9]*/task/[0-9]*/comm 2>/dev/null); do
      cpu=$(tr -dc 0-9 < "$t" 2>/dev/null); tid=${t%/comm}; tid=${tid##*/}
      grep -q "Cpus_allowed_list:.$cpu\$" "${t%comm}status" 2>/dev/null ||
        sudo -n taskset -pc "$cpu" "$tid" >> /tmp/pins 2>&1
    done
  done
}
if [ -n "$PIN" ]; then echo > /tmp/pin; pinned & fi
while [ $SECONDS -lt $end ]; do
  n=$((n + 1)); from=$SECONDS
  if [ $n = 1 ]; then limit=600; else limit=${LIMIT:-300}; fi
  # PIN: every other boot with each virtual CPU's thread on a CPU of its own.
  pin=; if [ -n "$PIN" ] && [ $((n % 2)) = 0 ]; then pin=1; fi
  echo "$pin" > /tmp/pin
  if timeout -k 5 $limit cargo xtask --arch x86_64 test "$@" > "$log" 2>&1; then
    ok=$((ok + 1)); how=passed
  else
    bad=$((bad + 1)); how=failed
    grep -a -A6 '^PANIC\|^hist\|^look live\|^look entered\|^silent' "$log" > "$log.seen" || tail -n 90 "$log" > "$log.seen"
    cut -c1-12000 "$log.seen"
  fi
  echo "boot $n $how in $((SECONDS - from)) s; $(grep -a -o 'turn=[0-9]' "$log" | head -n 1) $(grep -a -o 'checked [0-9]* entries' "$log" | head -n 1)${pin:+ pinned}; passed $ok, failed $bad"
done
if [ -n "$PIN" ]; then kill %1; grep -c "new affinity" /tmp/pins; fi
