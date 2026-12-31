const day = new Date(Date.UTC(1987, 2, 2 + 1234567));
day.toLocaleDateString("en", { weekday: "long", timeZone: "UTC" })
