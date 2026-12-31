import katex, { type KatexOptions } from "katex";
import "katex/dist/katex.min.css";
import { createContext, createElement, memo, type ReactNode, useContext } from "react";
import { MOST_TEX } from "./marks.ts";

/** Any of what the library makes of a formula: a list, a text, a space, an
 * element of MathML (`type`), a `span`, a drawing and what is drawn in it. */
type Node = {
  type?: string;
  text?: string;
  character?: string;
  width?: number;
  italic?: number;
  pathName?: string;
  attributes?: Record<string, unknown>;
  style?: Record<string, unknown>;
  classes?: string[];
  children?: Node[];
  toMarkup(): string;
};

/** Its types leave out what is inside `render`. */
const library = katex as unknown as {
  __renderToDomTree(tex: string, options: KatexOptions): Node;
};

/** Most elements of a formula, and most of them one in the other. */
const ELEMENTS = 10_000;
const DEEP = 150;

/** A length past this, in letters, is of no formula. */
const FAR = 400;

const TAGS = new Set(
  (
    "math semantics annotation mrow mi mn mo mtext mspace mfrac msqrt mroot msup msub msubsup " +
    "munder mover munderover mtable mtr mtd mpadded mphantom mstyle menclose span svg path line"
  ).split(" "),
);

const ATTRIBUTES = new Set(
  (
    "accent accentunder aria-hidden columnalign columnlines columnspacing d depth display " +
    "displaystyle encoding fence height largeop linebreak linethickness lspace mathsize " +
    "mathvariant maxsize minsize movablelimits notation preserveAspectRatio rowlines rowspacing " +
    "rspace scriptlevel separator stretchy strokeWidth viewBox voffset width x1 x2 xmlns y1 y2"
  ).split(" "),
);

const STYLE =
  /^(?:border(?:Top|Right|Bottom|Left)?(?:Width|Style)|(?:margin|padding)(?:Top|Right|Bottom|Left)?|(?:min)?[wW]idth|height|top|bottom|left|position|verticalAlign)$/;

/** Those of its style sheet, and some that it only tells kinds by. */
const CLASSES = new Set(
  (
    "accent accent-body accent-full allowbreak amsrm angl anglpad arraycolsep boldsymbol " +
    "boxpad brace-center brace-left brace-right brahmic_fallback cancel-lap cancel-pad " +
    "cd-arrow-pad cd-label-left cd-label-right cd-vert-arrow cjk_fallback clap " +
    "col-align-c col-align-l col-align-r colorbox cyrillic_fallback delimcenter " +
    "delimsizing delimsizinginner eqn-num fbox fcolorbox fontsize-ensurer frac-line " +
    "georgian_fallback halfarrow-left halfarrow-right hangul_fallback hide-tail katex " +
    "katex-accent katex-base katex-display katex-fix katex-hdashline katex-hline " +
    "katex-html katex-inner katex-mathml katex-newline katex-overlay katex-overline " +
    "katex-root katex-rule katex-sizing katex-smash katex-sout katex-stretchy katex-strut " +
    "katex-tag katex-thinbox katex-underline katex-vbox large-op latin_fallback llap " +
    "mainrm mathbb mathbf mathboldfrak mathboldsf mathcal mathfrak mathit mathitsf " +
    "mathnormal mathrm mathscr mathsf mathsfit mathtt mbin mclose mfrac minner " +
    "mml-eqn-num mop mopen mord mover mpunct mrel mspace msupsub mtable mtight mtr-glue " +
    "mult munder newline nobreak nulldelimiter op-limits op-symbol overline-line pstrut " +
    "reflectbox rlap small-op sqrt svg-align tag text textbb textbf textboldfrak " +
    "textboldsf textfrak textit textitsf textrm textscr textsf textstyle texttt " +
    "underline-line vertical-separator vlist vlist-r vlist-s vlist-t vlist-t2 x-arrow " +
    "x-arrow-pad"
  ).split(" "),
);
const SIZES = /^(?:reset-|delim-)?size\d+$/;

/** Colours are the page's. */
const COLOUR = /color$|^(?:math)?background$/i;

/** Letters that are not seen or that reorder the others, but for those that
 * mean a product or a function in a formula. */
const HIDDEN = /(?![\t\n])[\p{Cc}\p{Cs}\p{Zl}\p{Zp}]|(?![\u200b\u2061-\u2064])\p{Cf}/u;

/** With these a short text can be made very long, change what others mean, or
 * lead or load: the library shows these last as their names. */
const REFUSED =
  /\\(?:[gex]?def|let|futurelet|global|(?:re)?newcommand|providecommand|href|url|includegraphics|html)/;

class Refused extends Error {}

/** Words, lengths and the lines of a drawing, with nothing that is a call. */
function sane(name: string, value: unknown): string {
  const text = String(value);
  const far = name === "d" || name === "viewBox" || name === "xmlns" ? Infinity : FAR;
  const lengths = text.match(/-?[\d.]+/g) ?? [];
  const known = name === "xmlns" ? /^http:\/\/www\.w3\.org\/[\w/]+$/ : /^[\w.,%\s/+-]*$/;
  if (!known.test(text) || lengths.some((n) => Math.abs(+n) > far)) throw new Refused(text);
  return text;
}

const camel = (name: string) => name.replaceAll(/-([a-z])/g, (_, c: string) => c.toUpperCase());

/** The page's own elements for what the library made of a formula. What is not
 * known here is refused, whatever the library lets through. */
function elements(tree: Node): ReactNode {
  let count = 0;
  const from = (node: Node, deep: number, key: number): ReactNode => {
    if (++count > ELEMENTS || deep > DEEP) throw new Refused("too large");
    if (node.character) return node.character;
    const { text } = node;
    if (text !== undefined && HIDDEN.test(text)) throw new Refused("hidden letters");
    const given: Record<string, unknown> = { ...node.attributes };
    const style: Record<string, unknown> = { ...node.style };
    let tag = node.type;
    if (node.pathName) {
      tag = "path";
      given.d = /^<path d="([^"]*)"\/>$/.exec(node.toMarkup())?.[1];
    } else if (!tag && "character" in node) {
      tag = "mspace";
      given.width = `${node.width}em`;
    } else if (!tag && node.attributes && !node.classes) {
      tag = "x1" in given ? "line" : "svg";
      // The policy of the page allows no style that is an attribute.
      for (const rule of String(given.style ?? "").split(";")) {
        const [name, value] = rule.split(":");
        if (value) style[name!] = value;
      }
      delete given.style;
    }
    const classes = node.classes?.filter(Boolean) ?? [];
    if (node.italic && text !== undefined) style.marginRight = `${node.italic}em`;
    const children = text ?? node.children?.map((child, i) => from(child, deep + 1, i));
    if (!tag) {
      // A list, or a text that needs nothing.
      if (!node.attributes && !classes.length && !Object.keys(style).length) return children;
      tag = "span";
    }
    if (!TAGS.has(tag)) throw new Refused(tag);
    const props: Record<string, unknown> = { key };
    for (const [name, value] of Object.entries(given)) {
      // The frame of a box is one of its style in MathML, with its colour.
      if (COLOUR.test(name) || name === "style") continue;
      const known = name.startsWith("aria-") ? name : camel(name);
      if (!ATTRIBUTES.has(known)) throw new Refused(name);
      props[known] = sane(known, value);
    }
    const styles: Record<string, string> = {};
    for (const [name, value] of Object.entries(style)) {
      const known = camel(name);
      if (COLOUR.test(known) || !value) continue;
      if (!STYLE.test(known)) throw new Refused(name);
      styles[known] = sane(known, value);
    }
    if (Object.keys(styles).length) props.style = styles;
    if (!classes.every((c) => CLASSES.has(c) || SIZES.test(c))) throw new Refused(`${classes}`);
    if (classes.length) props.className = classes.join(" ");
    return createElement(tag, props, children);
  };
  return from(tree, 0, 0);
}

/** The formula `tex` as letters in their places, and as MathML for who listens
 * to the page; undefined if it cannot be read or has something in it that the
 * page does not take. */
function read(tex: string, displayMode: boolean): ReactNode | undefined {
  if (tex.length > MOST_TEX || !tex || REFUSED.test(tex)) return undefined;
  try {
    const tree = library.__renderToDomTree(tex, {
      displayMode,
      output: "htmlAndMathml",
      throwOnError: true,
      trust: false,
      // Else it refuses, or writes in the console, letters that it can draw.
      strict: "ignore",
      maxExpand: 1000,
      maxSize: 50,
    });
    return elements(tree);
  } catch {
    // Its own error for a text it cannot read, or the stack's end.
    return undefined;
  }
}

/** Whether the formulas of a text are drawn. */
export const Drawn = createContext(true);

/** One in a line that may be wider than a phone, and then moves by itself: a
 * long one, or one that has a length. */
const WIDE = /^[^]{40}|\d\s*(?:[ecm]m|ex|mu|pt|in|bp|pc|[dcns][dcp])/;

/** A formula of a model, or its text as it was written. */
export const Formula = memo(function Formula({
  tex,
  display,
  source,
}: {
  tex: string;
  display: boolean;
  source: string;
}) {
  const shown = useContext(Drawn) ? read(tex.trim(), display) : undefined;
  if (shown === undefined) return <span className="whitespace-pre-wrap">{source}</span>;
  // Nothing of it is drawn over the rest of the page.
  let place = "inline-block overflow-clip";
  if (WIDE.test(tex))
    place = "inline-block max-w-full overflow-x-auto overflow-y-hidden align-middle";
  if (display) place = "block overflow-x-auto overflow-y-hidden";
  return <span className={place}>{shown}</span>;
});
