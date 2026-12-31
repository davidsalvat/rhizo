import { createContext, type ReactNode, useContext, useEffect, useRef, useState } from "react";
import { reason } from "./maker.tsx";
import { save } from "./saved.ts";

/** Most that one answer shows. */
const MOST = 8;

/** Where the pictures of a task come from: none, where nothing shows them. */
export const Pictures = createContext<((path: string) => Promise<Blob>) | undefined>(undefined);
/** The paths that an answer shows. */
const Shown = createContext<Set<string> | undefined>(undefined);
/** The answer that something is in: another one for each. */
export const Within = Shown;

/** An answer, whose pictures are counted. */
export function Album({ children }: { children: ReactNode }) {
  const shown = useRef(new Set<string>());
  return <Shown value={shown.current}>{children}</Shown>;
}

/** A picture that the task made, or its words and why it is not seen. */
export function Picture({ says, path }: { says: string; path: string }) {
  const [read, shown] = [useContext(Pictures), useContext(Shown)];
  const [at, setAt] = useState("");
  const [bytes, setBytes] = useState<Blob>();
  const [why, setWhy] = useState("");
  useEffect(() => {
    if (!read || !shown) return;
    if (!shown.has(path) && shown.size === MOST) {
      setWhy(`an answer shows ${MOST} at most`);
      return;
    }
    shown.add(path);
    let [over, url] = [false, ""];
    read(path).then(
      (blob) => {
        if (over) return;
        setBytes(blob);
        setAt((url = URL.createObjectURL(blob)));
      },
      (e: unknown) => over || setWhy(reason(e)),
    );
    return () => {
      over = true;
      if (url) URL.revokeObjectURL(url);
    };
  }, [read, shown, path]);
  if (at && !why)
    return (
      <span className="has-tools relative my-1 block w-fit max-w-full">
        <img
          src={at}
          alt={says}
          className="block max-h-[28rem] max-w-full rounded"
          onError={() => setWhy("its bytes make no picture")}
        />
        {/* Where it is, for who wants the file. */}
        <span className="tools absolute right-1 bottom-1 left-1 flex items-center justify-end gap-2 text-[13px]">
          <bdi dir="ltr" className="truncate rounded-md bg-bg px-2 py-1 text-muted">
            {path}
          </bdi>
          <button
            className="button shrink-0"
            onClick={() => bytes && save(bytes, path.split("/").pop()!)}
          >
            Save
          </button>
        </span>
      </span>
    );
  return (
    <span>
      {says}{" "}
      <bdi dir="ltr" className="text-muted">
        ({path}
        {why && `: not shown, ${why}`})
      </bdi>
    </span>
  );
}
