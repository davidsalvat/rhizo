import { useEffect, useState } from "react";
import { type Event, Outside, type Server, type Task } from "./server.ts";

/** How the page stands with its server. */
type Link = "waiting" | "inside" | "lost" | "outside";

const MARK: Record<Task["state"], string> = {
  working: "border-2 border-accent",
  idle: "",
  ended: "bg-edge",
};

/** The tasks after `event`. */
function after(tasks: Task[], event: Event): Task[] {
  if ("tasks" in event) return event.tasks;
  if (!("task" in event)) return tasks;
  const others = tasks.filter((t) => t.id !== event.task.id);
  return [...others, event.task].toSorted((a, b) => a.id - b.id);
}

function Tasks({ tasks }: { tasks: Task[] }) {
  return (
    <ul className="p-2">
      {tasks.map((task) => (
        <li key={task.id} className="flex h-9 items-center gap-2 px-2">
          <i className={`size-2 shrink-0 rounded-full ${MARK[task.state]}`} />
          <span className="truncate">{task.name}</span>
          <span className="sr-only">{task.state}</span>
        </li>
      ))}
    </ul>
  );
}

const SAID: Record<Link, string> = {
  waiting: "",
  inside: "",
  lost: "The server does not answer. Trying again.",
  outside: "This link was used already. Press Enter in the terminal for a new one.",
};

export function App({ server, secret }: { server: Server; secret: string }) {
  const [tasks, setTasks] = useState<Task[]>([]);
  const [link, setLink] = useState<Link>("waiting");

  useEffect(() => {
    let over = false;
    void (async () => {
      let left = secret;
      while (!over) {
        try {
          if (left) await server.enter(left);
          left = "";
          for await (const event of server.events()) {
            if (over) return;
            setTasks((tasks) => after(tasks, event));
            setLink("inside");
          }
          setLink("lost");
        } catch (e) {
          if (e instanceof Outside) return setLink("outside");
          setLink("lost");
        }
        await new Promise((next) => setTimeout(next, 1000));
      }
    })();
    return () => {
      over = true;
    };
  }, [server, secret]);

  return (
    <div className="flex min-h-dvh bg-bg text-text">
      <aside className="flex w-64 flex-col bg-panel">
        <Tasks tasks={tasks} />
        <a className="mt-auto p-4 text-sm text-muted" href="/licences.txt">
          Licences
        </a>
      </aside>
      <main className="p-6 text-muted" role="status">
        {SAID[link]}
      </main>
    </div>
  );
}
