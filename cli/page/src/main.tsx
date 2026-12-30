import "./page.css";
import { createRoot } from "react-dom/client";
import { App } from "./app.tsx";
import { Server } from "./server.ts";

// The link's secret works once: it leaves the address bar at once.
const secret = location.hash.slice(1);
history.replaceState(null, "", location.pathname);

const server = new Server(location.origin, localStorage);
createRoot(document.getElementById("page")!).render(<App server={server} secret={secret} />);
