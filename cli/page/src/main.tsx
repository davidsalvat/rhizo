import "./page.css";
import { createRoot } from "react-dom/client";
import { App } from "./app.tsx";
import { Server } from "./server.ts";
import { Store } from "./store.ts";

// The link's secret works once: it leaves the address bar at once.
const secret = location.hash.slice(1);
history.replaceState(null, "", location.pathname);
// A new link opened in this same page.
addEventListener("hashchange", () => location.reload());

const seen = () => document.visibilityState === "visible";
const store = new Store(new Server(location.origin, localStorage), localStorage, seen, () =>
  location.reload(),
);
document.addEventListener("visibilitychange", () => store.shown());
// A page that gets wide has room for the list and a task.
matchMedia("(width >= 48rem)").addEventListener("change", () => store.setList(false));
void store.run(secret);
createRoot(document.getElementById("page")!).render(<App store={store} />);
