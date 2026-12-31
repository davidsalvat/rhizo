# layers.sh: seconds of `rhizo image pull` by the layers fetched at once, in turns
P='gcr.io/distroless/python3-debian13@sha256:PY'; B=oven/bun@sha256:68cb4fac8a13b70a8f4921ef471fef7978959debf5b7381210665a873b354df2
P=${P/PY/$(grep -A2 'python3-debian13@' cli/src/chat/tools.rs | grep -oE '[0-9a-f]{64}' | head -1)}
for n in 1 2 4 6 8 12; do
  sed -i "s/^pub const AT_ONCE: usize = .*/pub const AT_ONCE: usize = $n;/" cli/src/image/registry.rs
  cargo build -q --release -p rhizo-cli; cp target/release/rhizo "$RUNNER_TEMP/r-$n"
done
sed -i "s/^pub const AT_ONCE: usize = .*/pub const AT_ONCE: usize = 6;/" cli/src/image/registry.rs
sed -i 's/        .https_only(true)/        .https_only(true).max_idle_connections_per_host(6)/' cli/src/proxy.rs
cargo build -q --release -p rhizo-cli; cp target/release/rhizo "$RUNNER_TEMP/r-6kept"
for i in 1 2 3 4 5 6; do for n in 1 2 4 6 6kept 8 12; do for w in P B; do
  S=$RUNNER_TEMP/s-$i-$n-$w; mkdir "$S"; a=$(date +%s%N)
  "$RUNNER_TEMP/r-$n" --state "$S" image pull "${!w}" > out.txt 2>&1 </dev/null; e=$?; b=$(date +%s%N)
  echo "$w $n $(( (b - a) / 1000000 )) ms exit $e"; [ $e = 0 ] || tail -2 out.txt; rm -rf "$S"
done; done; done
