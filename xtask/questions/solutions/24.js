const found = [];
const seat = (row, left) => {
  if (left.length) return left.forEach((n) => seat([...row, n], left.filter((m) => m !== n)));
  const [ana, bo, cai, dov, eva, fin, gus, hoa] = ["Ana", "Bo", "Cai", "Dov", "Eva", "Fin", "Gus", "Hoa"].map((n) => row.indexOf(n) + 1);
  if (ana < fin && bo + 1 === eva && cai % 2 === 0 && Math.abs(fin - gus) === 3 && hoa === 8 && Math.abs(dov - hoa) === 1 && gus < eva && eva < cai) found.push(row.join(", "));
};
seat([], ["Ana", "Bo", "Cai", "Dov", "Eva", "Fin", "Gus", "Hoa"]);
found.join(" or ")
