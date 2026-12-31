import {
  createContext,
  type ReactNode,
  useContext,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import { type Chart, isChanged } from "./chart.ts";
import { Within } from "./picture.tsx";

/** A chart of the conversation, where it is and the answer that has it. */
type Held = { of: Chart; at: Element; answer: unknown };

/** The charts that a conversation shows. */
class Book {
  private held: Held[] = [];
  private readonly told = new Set<() => void>();

  add(one: Held): () => void {
    this.held = [...this.held, one].toSorted((a, b) =>
      a.at.compareDocumentPosition(b.at) & Node.DOCUMENT_POSITION_FOLLOWING ? -1 : 1,
    );
    this.told.forEach((tell) => tell());
    return () => {
      this.held = this.held.filter((o) => o !== one);
      this.told.forEach((tell) => tell());
    };
  }
  readonly listen = (tell: () => void) => {
    this.told.add(tell);
    return () => void this.told.delete(tell);
  };
  readonly all = () => this.held;
}

const Charts = createContext<Book | undefined>(undefined);

/** A conversation, whose charts may be changed by later answers. */
export function Versions({ children }: { children: ReactNode }) {
  const [book] = useState(() => new Book());
  return <Charts value={book}>{children}</Charts>;
}

const NONE: Held[] = [];
const none = () => NONE;
const quiet = () => () => {};

/** `of` and what it was before, in earlier answers, the first one first. */
export function useVersions(of: Chart): [React.RefObject<HTMLDivElement | null>, Chart[]] {
  const at = useRef<HTMLDivElement>(null);
  const [book, answer] = [useContext(Charts), useContext(Within)];
  useLayoutEffect(() => book?.add({ of, at: at.current!, answer }), [book, of, answer]);
  const all = useSyncExternalStore(book?.listen ?? quiet, book?.all ?? none, none);
  const versions = useMemo(() => {
    const found = [of];
    let last: unknown = answer;
    const here = all.findIndex((one) => one.of === of);
    for (const one of all.slice(0, Math.max(here, 0)).toReversed()) {
      // Two of one answer are beside each other, and not one changed.
      if (one.answer === last || !isChanged(one.of, found[0]!)) continue;
      found.unshift(one.of);
      last = one.answer;
    }
    return found;
  }, [all, of, answer]);
  return [at, versions];
}
