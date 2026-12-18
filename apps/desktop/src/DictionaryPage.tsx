import { Download, Pencil, Search, Sparkles, Trash2, Upload, X } from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { useDictionaryLimit } from "./AccountPanel";
import { Art } from "./Art";
import { PageHead } from "./PageHead";
import { type DictionaryWord, copyText, dictionaryAdd, dictionaryDelete, dictionaryImport, dictionaryList } from "./api";
import { useT } from "./i18n";
import { dictionaryIsFull, exportWords, isDictionaryFull, showDictionaryCount } from "./words";
import { useLibraryChanges } from "./library-events";

/** Shown on the empty banner as examples. The ready-made list works inside and is never listed. */
const EXAMPLES = ["Toshkent", "Samarqand", "Payme", "Telegram"];

export function DictionaryPage({ onPlans }: { onPlans: () => void }) {
  const t = useT();
  const limit = useDictionaryLimit();
  const [words, setWords] = useState<DictionaryWord[]>([]);
  const [problem, setProblem] = useState<string | null>(null);
  const [dialog, setDialog] = useState<"add" | "import" | null>(null);
  const [suggested, setSuggested] = useState("");
  const [editing, setEditing] = useState<DictionaryWord | null>(null);
  const [searching, setSearching] = useState(false);
  const [query, setQuery] = useState("");
  const [exported, setExported] = useState(false);

  const refresh = useCallback(() => {
    dictionaryList()
      .then((next) => {
        setWords(next);
        setProblem(null);
      })
      .catch(() => setProblem(t("words.readProblem")));
  }, [t]);

  useEffect(refresh, [refresh]);
  useLibraryChanges(refresh);

  // Only the person's own words, written or learned. The ready-made list keeps working unseen.
  const personal = useMemo(() => words.filter((word) => word.source !== "seed"), [words]);
  const full = dictionaryIsFull(personal.length, limit);
  const shown = useMemo(() => {
    const wanted = query.trim().toLocaleLowerCase();
    return personal.filter((word) => !wanted || word.term.toLocaleLowerCase().includes(wanted) || word.soundsLike.some((form) => form.toLocaleLowerCase().includes(wanted)));
  }, [personal, query]);

  const remove = async (term: string) => {
    try {
      await dictionaryDelete(term);
      refresh();
    } catch {
      setProblem(t("words.saveProblem"));
    }
  };

  const exportAll = async () => {
    try {
      await copyText(exportWords(personal));
      setExported(true);
      setTimeout(() => setExported(false), 1500);
    } catch {
      setProblem(t("problem.copy"));
    }
  };

  return (
    <div className="page-inner narrow">
      <PageHead title={t("nav.dictionary")}>
        <button type="button" className="btn solid" onClick={() => setDialog("import")}>
          {t("words.import")}
        </button>
        <button
          type="button"
          className="btn solid"
          onClick={() => {
            setSuggested("");
            setDialog("add");
          }}
        >
          {t("words.addNew")}
        </button>
      </PageHead>
      <div className="tabs">
        <span className="overline">{t("words.yours")}</span>
        {showDictionaryCount(personal.length, limit) && <span className="muted">{t("words.count", { count: personal.length, limit })}</span>}
        <div className="tabs-extra">
          {searching ? (
            <input
              type="text"
              className="history-search"
              placeholder={t("words.search")}
              aria-label={t("words.search")}
              autoFocus
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              onBlur={() => query === "" && setSearching(false)}
            />
          ) : (
            <button type="button" className="icon-btn" aria-label={t("words.search")} onClick={() => setSearching(true)}>
              <Search size={14} strokeWidth={1.6} />
            </button>
          )}
          <button type="button" className="icon-btn" aria-label={t("words.export")} title={t(exported ? "dictation.copied" : "words.export")} disabled={personal.length === 0} onClick={() => void exportAll()}>
            <Download size={14} strokeWidth={1.6} />
          </button>
        </div>
      </div>
      {problem && (
        <p className="problem" role="alert">
          {problem}
        </p>
      )}
      {full && limit !== null && (
        <section className="promo" role="status">
          <p>{t("words.fullNote", { limit })}</p>
          <button type="button" className="btn soft" onClick={onPlans}>
            {t("usage.plans")}
          </button>
        </section>
      )}
      {personal.length === 0 && (
        <section className="banner tall-banner morning">
          <Art name="banner-dictionary.webp" />
          <h2>{t("words.bannerTitle")}</h2>
          <p>{t("words.bannerBody")}</p>
          <div className="banner-chips">
            <button
              type="button"
              className="btn"
              onClick={() => {
                setSuggested("");
                setDialog("add");
              }}
            >
              {t("words.addWord")}
            </button>
            {EXAMPLES.map((term) => (
              <span key={term} className="glass-chip">
                {term}
              </span>
            ))}
          </div>
        </section>
      )}
      {shown.length > 0 && (
        <ul className="word-list">
          {shown.map((word) => (
            <li key={word.term}>
              {/* A correction reads the way it works: what was heard, then what is written. */}
              {word.soundsLike.length > 0 && <span className="word-heard muted selectable">{word.soundsLike.join(", ")} →</span>}
              <span className="word-term selectable">{word.term}</span>
              {word.source === "learned" && (
                <span className="learned" title={t("words.learned")} aria-label={t("words.learned")}>
                  <Sparkles size={13} strokeWidth={1.8} />
                </span>
              )}
              <span className="row-push" />
              <button type="button" className="icon-btn row-delete" aria-label={t("words.edit")} title={t("words.edit")} onClick={() => setEditing(word)}>
                <Pencil size={14} strokeWidth={1.6} />
              </button>
              <button type="button" className="icon-btn row-delete" aria-label={t("words.delete")} title={t("words.delete")} onClick={() => void remove(word.term)}>
                <Trash2 size={14} strokeWidth={1.6} />
              </button>
            </li>
          ))}
        </ul>
      )}
      {shown.length === 0 && query !== "" && <p className="empty">{t("history.noMatch")}</p>}
      {dialog === "add" && <AddWordDialog initial={suggested} limit={limit} onClose={() => setDialog(null)} onSaved={refresh} />}
      {editing && <AddWordDialog initial={editing.term} editing={editing} limit={limit} onClose={() => setEditing(null)} onSaved={refresh} />}
      {dialog === "import" && <ImportDialog full={full} limit={limit} onClose={() => setDialog(null)} onSaved={refresh} />}
    </div>
  );
}

interface AddWordProps {
  initial: string;
  editing?: DictionaryWord;
  limit: number | null;
  onClose: () => void;
  onSaved: () => void;
}

function AddWordDialog({ initial, editing, limit, onClose, onSaved }: AddWordProps) {
  const t = useT();
  const [correcting, setCorrecting] = useState((editing?.soundsLike.length ?? 0) > 0);
  const [wrong, setWrong] = useState(editing?.soundsLike.join(", ") ?? "");
  const [term, setTerm] = useState(initial);
  const [problem, setProblem] = useState<"invalid" | "full" | null>(null);
  const ready = term.trim() !== "" && (!correcting || wrong.trim() !== "");

  const save = async () => {
    try {
      const forms = correcting ? wrong.split(",").map((form) => form.trim()).filter(Boolean) : [];
      await dictionaryAdd(term.trim(), forms);
      // A word renamed is a new entry; the old spelling goes.
      if (editing && editing.term !== term.trim()) await dictionaryDelete(editing.term);
      onSaved();
      onClose();
    } catch (error) {
      setProblem(isDictionaryFull(error) ? "full" : "invalid");
    }
  };

  return (
    <div className="scrim" role="dialog" aria-modal="true" aria-label={t("words.addTitle")} onClick={(event) => event.target === event.currentTarget && onClose()}>
      <form
        className="dialog"
        onSubmit={(event) => {
          event.preventDefault();
          if (ready) void save();
        }}
      >
        <h2>{t(editing ? "words.editTitle" : "words.addTitle")}</h2>
        <div className="field-row">
          <span>{t("words.correctToggle")}</span>
          <button type="button" className="toggle" role="switch" aria-checked={correcting} aria-label={t("words.correctToggle")} onClick={() => setCorrecting((on) => !on)} />
        </div>
        {correcting && <input type="text" className="field" placeholder={t("words.wrongForm")} aria-label={t("words.wrongForm")} value={wrong} onChange={(event) => setWrong(event.target.value)} />}
        <input type="text" className="field" maxLength={64} placeholder={t(correcting ? "words.rightForm" : "words.newWord")} aria-label={t(correcting ? "words.rightForm" : "words.newWord")} autoFocus value={term} onChange={(event) => setTerm(event.target.value)} />
        <p className="group-note">{t("words.bothScripts")}</p>
        {problem && (
          <p className="inline-problem" role="alert">
            {problem === "full" && limit !== null ? t("words.full", { limit }) : t("words.invalid")}
          </p>
        )}
        <div className="dialog-actions">
          <button type="button" className="btn" onClick={onClose}>
            {t("dialog.cancel")}
          </button>
          <button type="submit" className="btn solid" disabled={!ready}>
            {t(editing ? "dialog.done" : "words.addWord")}
          </button>
        </div>
      </form>
    </div>
  );
}

function ImportDialog({ full, limit, onClose, onSaved }: { full: boolean; limit: number | null; onClose: () => void; onSaved: () => void }) {
  const t = useT();
  const [text, setText] = useState("");
  const [result, setResult] = useState<number | null>(null);
  const [problem, setProblem] = useState(false);

  const run = async () => {
    try {
      setResult(await dictionaryImport(text));
      setProblem(false);
      onSaved();
    } catch {
      setProblem(true);
    }
  };

  return (
    <div className="scrim" role="dialog" aria-modal="true" aria-label={t("words.import")} onClick={(event) => event.target === event.currentTarget && onClose()}>
      <div className="dialog wide">
        <button type="button" className="icon-btn dialog-close" aria-label={t("window.close")} onClick={onClose}>
          <X size={15} strokeWidth={1.6} />
        </button>
        <h2>{t("words.import")}</h2>
        <p className="muted">{t("words.importHelp")}</p>
        <textarea className="field tall" rows={8} autoFocus aria-label={t("words.import")} value={text} onChange={(event) => setText(event.target.value)} />
        {result !== null && (
          <p className="group-note" role="status">
            {t("words.imported", { count: result })}
          </p>
        )}
        {result !== null && full && limit !== null && (
          <p className="group-note" role="status">
            {t("words.importFull", { limit })}
          </p>
        )}
        {problem && (
          <p className="inline-problem" role="alert">
            {t("words.saveProblem")}
          </p>
        )}
        <div className="dialog-actions">
          <button type="button" className="btn" onClick={onClose}>
            {t("dialog.close")}
          </button>
          <button type="button" className="btn solid" disabled={text.trim() === ""} onClick={() => void run()}>
            <Upload size={13} strokeWidth={1.6} />
            {t("words.import")}
          </button>
        </div>
      </div>
    </div>
  );
}
