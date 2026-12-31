"Seventy grey herons waited, quite Extraordinarily still, by the frozen Millpond.".replace(/[a-z]+/gi, (word) =>
  [...word].map((c, i) => {
    const first = c < "a" ? 65 : 97;
    return String.fromCharCode(first + ((c.charCodeAt(0) - first + i + 1) % 26));
  }).join(""),
)
