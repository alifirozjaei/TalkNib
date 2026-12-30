import { useId, useRef, useState } from "react";
import { Check, ChevronDown, Search, X } from "lucide-react";
import { cx, inputClass } from "../ui";

const names = new Intl.DisplayNames(undefined, { type: "language", fallback: "none" });
const englishNames = new Intl.DisplayNames(["en"], { type: "language", fallback: "none" });
const labels = new Map<string, { name: string; native: string; search: string }>();

export function baseLanguage(code: string) {
  return code.split(/[-_]/)[0].toLowerCase();
}

function describe(code: string) {
  const saved = labels.get(code);
  if (saved) return saved;
  const base = baseLanguage(code);
  const local = names.of(base) ?? englishNames.of(base) ?? base;
  const native = new Intl.DisplayNames([base], { type: "language", fallback: "none" }).of(base) ?? "";
  const name = code === base ? local : local + " · " + code;
  const search = [name, native, englishNames.of(base), code].join(" ").toLowerCase();
  const result = { name, native, search };
  labels.set(code, result);
  return result;
}

export function languageName(code: string) {
  return code ? describe(code).name : "";
}

interface Props {
  id: string;
  label: string;
  codes: string[];
  value: string;
  onChange: (code: string) => void;
  disabled?: boolean;
  emptyLabel?: string;
}

export function LanguagePicker({ id, label, codes, value, onChange, disabled, emptyLabel }: Props) {
  const dialog = useRef<HTMLDialogElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const listId = useId();
  const [query, setQuery] = useState("");
  const [index, setIndex] = useState(0);
  const filter = query.trim().toLowerCase();
  const options = codes
    .filter((code) => code && describe(code).search.includes(filter))
    .sort((a, b) => languageName(a).localeCompare(languageName(b)));
  // A short code can also appear inside another language's name, e.g. fr in Afrikaans.
  const exact = options.findIndex((code) => code.toLowerCase() === filter);
  if (exact > 0) options.unshift(...options.splice(exact, 1));
  if (emptyLabel && exact < 0 && emptyLabel.toLowerCase().includes(filter)) options.unshift("");
  const current = Math.min(index, options.length - 1);
  function choose(code: string) {
    dialog.current?.close();
    onChange(code);
  }

  return (
    <>
      <button
        type="button" id={id} disabled={disabled} aria-haspopup="dialog"
        className="focus-ring flex h-9 w-full min-w-0 items-center justify-between gap-2 rounded-lg border border-line bg-surface-2 px-3 text-start text-sm text-ink hover:border-accent/50 disabled:opacity-50"
        onClick={() => {
          setQuery("");
          setIndex(0);
          dialog.current?.showModal();
          input.current?.focus();
          document.getElementById(listId)?.scrollTo(0, 0);
        }}>
        <span className="truncate">{value ? languageName(value) : emptyLabel ?? "Choose language"}</span>
        <ChevronDown aria-hidden className="size-4 shrink-0 text-muted" />
      </button>
      <dialog ref={dialog} aria-label={label} className="glass m-auto w-[min(22rem,90vw)] rounded-xl border border-line p-3 text-ink"
        onClick={(event) => {
          if (event.target !== event.currentTarget) return;
          const rect = event.currentTarget.getBoundingClientRect();
          if (event.clientX < rect.left || event.clientX > rect.right ||
              event.clientY < rect.top || event.clientY > rect.bottom) {
            event.currentTarget.close();
          }
        }}>
        <div className="mb-2 flex items-center justify-between">
          <h3 className="text-sm font-semibold">{label}</h3>
          <button type="button" className="focus-ring rounded-md p-1.5 hover:bg-surface-2"
            aria-label="Close language picker" onClick={() => dialog.current?.close()}>
            <X className="size-4" />
          </button>
        </div>
        <div className="relative">
          <Search aria-hidden className="pointer-events-none absolute start-3 top-2.5 size-4 text-muted" />
          <input ref={input} value={query} type="text" role="combobox" dir="auto"
            className={cx(inputClass, "ps-9")} autoComplete="off" spellCheck={false} placeholder="Search languages"
            aria-label={"Search languages · " + label} aria-controls={listId} aria-expanded="true"
            aria-autocomplete="list" aria-activedescendant={current < 0 ? undefined : listId + "-" + current}
            onChange={(event) => {
              setQuery(event.target.value);
              setIndex(0);
              document.getElementById(listId)?.scrollTo(0, 0);
            }}
            onKeyDown={(event) => {
              if (event.nativeEvent.isComposing || !options.length) return;
              if (event.key === "Enter") {
                event.preventDefault();
                choose(options[current]);
              }
              if (event.key === "ArrowDown" || event.key === "ArrowUp") {
                event.preventDefault();
                const next = (current + (event.key === "ArrowDown" ? 1 : -1) + options.length) % options.length;
                setIndex(next);
                document.getElementById(listId + "-" + next)?.scrollIntoView({ block: "nearest" });
              }
            }}
          />
        </div>
        <ul role="listbox" aria-label={label} id={listId}
          className="mt-2 max-h-[min(12rem,42vh)] overflow-y-auto overscroll-contain">
          {options.map((code, i) => {
            const item = code ? describe(code) : null;
            return (
              <li role="option" key={code} id={listId + "-" + i} aria-selected={value === code}
                className={cx("flex min-h-9 cursor-pointer items-center gap-2 rounded-md px-2 text-sm hover:bg-surface-2",
                  i === current && "bg-accent-soft text-accent")}
                onClick={() => choose(code)}>
                <span className="min-w-0 flex-1 truncate">{item?.name ?? emptyLabel}</span>
                {item?.native && item.native !== item.name && (
                  <bdi lang={code} className="max-w-[42%] truncate text-xs text-muted">{item.native}</bdi>
                )}
                {value === code && <Check className="size-4 shrink-0 text-accent" />}
              </li>
            );
          })}
        </ul>
        {!options.length && <p role="status" className="py-3 text-center text-sm text-muted">No matching language</p>}
      </dialog>
    </>
  );
}
