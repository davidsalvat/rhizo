import { createContext, type ReactNode, useContext, useEffect, useRef, useState } from "react";
import { reason } from "./maker.tsx";

/** Most that one answer shows. */
const MOST = 8;

/** Where the pictures of a task come from: none, where nothing shows them. */
export const Pictures = createContext<((path: string) => Promise<Blob>) | undefined>(undefined);
/** The paths that an answer shows. */
const Shown = createContext<Set<string> | undefined>(undefined);

/** An answer, whose pictures are counted. */
export function Album({ children }: { children: ReactNode }) {
  const shown = useRef(new Set<string>());
  return <Shown value={shown.current}>{children}</Shown>;
}

/** A picture that the task made, or its words and why it is not seen. */
export function Picture({ says, path }: { says: string; path: string }) {
  const [read, shown] = [useContext(Pictures), useContext(Shown)];
  const [at, setAt] = useState("");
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
      (blob) => over || setAt((url = URL.createObjectURL(blob))),
      (e: unknown) => over || setWhy(reason(e)),
    );
    return () => {
      over = true;
      if (url) URL.revokeObjectURL(url);
    };
  }, [read, shown, path]);
  if (at && !why)
    return (
      <img
        src={at}
        alt={says}
        className="my-1 block max-h-[28rem] max-w-full rounded"
        onError={() => setWhy("its bytes make no picture")}
      />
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
