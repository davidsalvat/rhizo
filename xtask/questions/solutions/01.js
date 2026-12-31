let n = 0;
for (let i = 23456; i <= 87654; i++) {
  let prime = true;
  for (let d = 2; d * d <= i && prime; d++) prime = i % d !== 0;
  if (prime) n++;
}
n
