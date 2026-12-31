const ways = [1];
for (let n = 1; n <= 70; n++) {
  ways[n] = [13, 34, 55].includes(n) ? 0 : (ways[n - 1] ?? 0) + (ways[n - 3] ?? 0) + (ways[n - 4] ?? 0);
}
ways[70]
