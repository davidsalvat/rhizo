let owed = 1850000;
for (;;) {
  owed += Math.floor((owed * 73 * 2 + 12000) / 24000);
  if (owed <= 61240) break;
  owed -= 61240;
}
(owed / 100).toFixed(2)
