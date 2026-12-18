import { BarChart3, BookOpen, CircleUser, Download, FileAudio, Gift, Mic, Moon, NotebookPen, PanelLeft, Scissors, Settings as SettingsIcon, Sun, Wand2 } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { Art } from "./Art";
import { DictationPage, FirstUseSheet } from "./DictationPage";
import { DictionaryPage } from "./DictionaryPage";
import { type InsightsTab, InsightsPage } from "./InsightsPage";
import { type Section, SettingsSheet } from "./SettingsPage";
import { Setup } from "./Setup";
import { NotesPage } from "./NotesPage";
import { FilesPage } from "./FilesPage";
import { SnippetsPage } from "./SnippetsPage";
import { TransformsPage } from "./TransformsPage";
import { NoticeCard, PlansDialog, UsageCard } from "./AccountPanel";
import { WindowButtons } from "./WindowButtons";
import { InviteDialog } from "./InviteDialog";
import { ensureInviteSnippet, inviteDue, lastInviteShown, loadReferral, rememberInviteShown } from "./invite";
import { LEGAL_VERSION } from "../../../packages/shared/src/plans";
import { type Referral, type SettingKey, type Settings, finishSetup, recordConsent, setSetting, settings, takePlansRequest, updateInstall, updateReady } from "./api";
import { LocaleContext, type MessageKey, translator } from "./i18n";
import { useLibraryChanges } from "./library-events";

type Page = "dictation" | "insights" | "dictionary" | "snippets" | "notes" | "files" | "transforms";

const PAGES: { id: Page; label: MessageKey; Icon: typeof Mic }[] = [
  { id: "dictation", label: "nav.dictation", Icon: Mic },
  { id: "insights", label: "nav.insights", Icon: BarChart3 },
  { id: "dictionary", label: "nav.dictionary", Icon: BookOpen },
  { id: "snippets", label: "nav.snippets", Icon: Scissors },
  { id: "notes", label: "nav.notes", Icon: NotebookPen },
  { id: "files", label: "nav.files", Icon: FileAudio },
  { id: "transforms", label: "nav.transforms", Icon: Wand2 },
];

const UPDATE_LOOK_MS = 60_000;
const SIDE_CLOSED_KEY = "yozma.side-closed";

/** Only a convenience: when the browser's storage is gone the rail simply starts open. */
function rememberedSideOpen(): boolean {
  try {
    return localStorage.getItem(SIDE_CLOSED_KEY) === null;
  } catch {
    return true;
  }
}

function rememberSideOpen(open: boolean) {
  try {
    if (open) localStorage.removeItem(SIDE_CLOSED_KEY);
    else localStorage.setItem(SIDE_CLOSED_KEY, "1");
  } catch {
    // It opens again next time, nothing more.
  }
}

/** The chosen theme wins over the system's, and `system` leaves it to the stylesheet. */
function applyTheme(theme: Settings["theme"]) {
  if (theme === "system") document.documentElement.removeAttribute("data-theme");
  else document.documentElement.setAttribute("data-theme", theme);
}

function isDark(theme: Settings["theme"]): boolean {
  return theme === "dark" || (theme === "system" && matchMedia("(prefers-color-scheme: dark)").matches);
}

export function App() {
  const [current, setCurrent] = useState<Settings | null>(null);
  // Kept as a key, so it is said in whichever language is chosen by the time it shows.
  const [problem, setProblem] = useState<MessageKey | null>(null);
  // `?page=settings` opens the sheet directly when looking at it in a browser. Never in a build.
  const [sheet, setSheet] = useState<Section | null>(() => {
    if (!import.meta.env.DEV) return null;
    const query = new URLSearchParams(location.search);
    return query.get("page") === "settings" ? ((query.get("section") as Section | null) ?? "general") : null;
  });
  // `?page=dictionary` opens a page directly when looking at it in a browser. Never in a build.
  const [page, setPage] = useState<Page>(() => {
    if (!import.meta.env.DEV) return "dictation";
    const wanted = new URLSearchParams(location.search).get("page");
    return PAGES.find((item) => item.id === wanted)?.id ?? "dictation";
  });
  const [insightsTab, setInsightsTab] = useState<InsightsTab>(() =>
    import.meta.env.DEV && new URLSearchParams(location.search).get("tab") === "voice" ? "voice" : "usage",
  );
  const [firstUse, setFirstUse] = useState(() => import.meta.env.DEV && new URLSearchParams(location.search).has("firstuse"));
  const [sideOpen, setSideOpen] = useState(rememberedSideOpen);
  const [updateVersion, setUpdateVersion] = useState<string | null>(null);
  const [plansOpen, setPlansOpen] = useState(false);
  const [invite, setInvite] = useState<Referral | null>(null);
  const [inviteOpen, setInviteOpen] = useState(false);

  const locale = current?.locale ?? "uz-Latn";
  const t = translator(locale);

  useEffect(() => {
    const look = () => void updateReady().then(setUpdateVersion, () => setUpdateVersion(null));
    look();
    const timer = setInterval(look, UPDATE_LOOK_MS);
    return () => clearInterval(timer);
  }, []);

  useEffect(() => {
    settings()
      .then(setCurrent)
      .catch(() => setProblem("problem.settings"));
  }, []);

  // Settings changed on another device arrive while the Hub is open.
  const rereadSettings = useCallback(() => void settings().then(setCurrent, () => {}), []);
  useLibraryChanges(rereadSettings);

  // The bar's "plans" button opens the Hub, or brings it to the front, and asks for this.
  useEffect(() => {
    const look = () => void takePlansRequest().then((asked) => asked && setPlansOpen(true), () => {});
    look();
    window.addEventListener("focus", look);
    return () => window.removeEventListener("focus", look);
  }, []);

  // Once set up and signed in: the invite phrase joins the snippets, and the invite window opens
  // by itself on the first visit and then at most once a week.
  const onboarded = current?.onboarded ?? false;
  useEffect(() => {
    if (!onboarded) return;
    let gone = false;
    void loadReferral().then((info) => {
      if (gone || !info) return;
      setInvite(info);
      void ensureInviteSnippet(info).catch(() => {});
      const now = Date.now();
      if (!firstUse && inviteDue(info, lastInviteShown(), now)) {
        rememberInviteShown(now);
        setInviteOpen(true);
      }
    });
    return () => {
      gone = true;
    };
    // Only when setup finishes or the Hub opens; the first-use sheet waits for the next visit.
  }, [onboarded]);

  const openInvite = useCallback(() => {
    setInviteOpen(true);
    void loadReferral().then((info) => info && setInvite(info));
  }, []);

  useEffect(() => {
    if (!current) return;
    applyTheme(current.theme);
    document.documentElement.lang = current.locale;
  }, [current]);

  const choose = useCallback(async (key: SettingKey, value: string) => {
    try {
      await setSetting(key, value);
      setCurrent(await settings());
      setProblem(null);
    } catch {
      setProblem("problem.save");
    }
  }, []);

  const finish = useCallback(async () => {
    try {
      await finishSetup();
      // Written down where it can be shown later. Not getting through does not stop anyone.
      void recordConsent(LEGAL_VERSION).catch(() => {});
      setCurrent(await settings());
      setProblem(null);
      setFirstUse(true);
    } catch {
      setProblem("problem.save");
    }
  }, []);

  if (!current) {
    return problem ? (
      <p className="problem" role="alert">
        {t(problem)}
      </p>
    ) : null;
  }

  if (!current.onboarded) {
    return (
      <LocaleContext.Provider value={locale}>
        <Setup current={current} onChoose={(key, value) => void choose(key, value)} onFinish={() => void finish()} onSkip={rereadSettings} />
      </LocaleContext.Provider>
    );
  }

  const dark = isDark(current.theme);
  // With the words gone, an icon says what it is when the pointer rests on it.
  const closedHint = (label: MessageKey) => (sideOpen ? undefined : t(label));
  const toggleSide = () => {
    rememberSideOpen(!sideOpen);
    setSideOpen(!sideOpen);
  };

  return (
    <LocaleContext.Provider value={locale}>
      <div className="app">
        <header className="titlebar" data-tauri-drag-region>
          <div className="titlebar-group">
            <button type="button" className="icon-btn" aria-label={t("title.sidebar")} aria-pressed={sideOpen} onClick={toggleSide}>
              <PanelLeft size={15} strokeWidth={1.6} />
            </button>
            <button type="button" className="icon-btn" aria-label={t("title.account")} onClick={() => setSheet("account")}>
              <CircleUser size={15} strokeWidth={1.6} />
            </button>
          </div>
          <div className="titlebar-group">
            <button type="button" className="icon-btn" aria-label={t("title.theme")} onClick={() => void choose("theme", dark ? "light" : "dark")}>
              {dark ? <Sun size={15} strokeWidth={1.6} /> : <Moon size={15} strokeWidth={1.6} />}
            </button>
            <WindowButtons />
          </div>
        </header>
        <div className="shell">
          <nav className={sideOpen ? "side" : "side closed"} aria-label="Yozma">
            <div className="brand">
              <Art name="logo.png" />
              <span className="side-label">Yozma</span>
            </div>
            <div className="nav">
              {PAGES.map(({ id, label, Icon }) => (
                <button
                  key={id}
                  type="button"
                  className={!sheet && page === id ? "nav-item chosen" : "nav-item"}
                  aria-current={!sheet && page === id ? "page" : undefined}
                  title={closedHint(label)}
                  onClick={() => {
                    setSheet(null);
                    setPage(id);
                  }}
                >
                  <Icon size={15} strokeWidth={1.6} />
                  <span className="side-label">{t(label)}</span>
                </button>
              ))}
            </div>
            <div className="side-rest" />
            <NoticeCard />
            <UsageCard onPlans={() => setPlansOpen(true)} />
            <div className="foot">
              {updateVersion && (
                <button type="button" className="nav-item update-row" title={closedHint("update.install") ?? updateVersion} onClick={() => void updateInstall()}>
                  <Download size={15} strokeWidth={1.6} />
                  <span className="side-label">{t("update.install")}</span>
                </button>
              )}
              {invite && (
                <button type="button" className="nav-item invite-row" title={closedHint("invite.nav")} onClick={openInvite}>
                  <Gift size={15} strokeWidth={1.6} />
                  <span className="side-label">{t("invite.nav")}</span>
                </button>
              )}
              <button type="button" className={sheet ? "nav-item chosen" : "nav-item"} title={closedHint("nav.settings")} onClick={() => setSheet("general")}>
                <SettingsIcon size={15} strokeWidth={1.6} />
                <span className="side-label">{t("nav.settings")}</span>
              </button>
            </div>
          </nav>
          <main className="page">
            {problem && (
              <p className="problem" role="alert">
                {t(problem)}
              </p>
            )}
            {page === "dictation" && (
              <DictationPage
                hotkey={current.hotkey}
                onFirstUse={() => setFirstUse(true)}
                onOpenVoice={() => {
                  setInsightsTab("voice");
                  setPage("insights");
                }}
              />
            )}
            {page === "insights" && <InsightsPage tab={insightsTab} onTab={setInsightsTab} />}
            {page === "dictionary" && <DictionaryPage onPlans={() => setPlansOpen(true)} />}
            {page === "snippets" && <SnippetsPage />}
            {page === "notes" && <NotesPage hotkey={current.hotkey} />}
            {page === "files" && <FilesPage onPlans={() => setPlansOpen(true)} />}
            {page === "transforms" && <TransformsPage current={current} onChoose={(key, value) => void choose(key, value)} />}
          </main>
        </div>
        {sheet && <SettingsSheet section={sheet} onSection={setSheet} current={current} onChoose={(key, value) => void choose(key, value)} onClose={() => setSheet(null)} />}
        {firstUse && (
          <FirstUseSheet
            hotkey={current.hotkey}
            onClose={() => setFirstUse(false)}
            onOpenNotes={() => {
              setFirstUse(false);
              setPage("notes");
            }}
          />
        )}
        {plansOpen && <PlansDialog onClose={() => setPlansOpen(false)} />}
        {inviteOpen && invite && !plansOpen && <InviteDialog info={invite} onChanged={setInvite} onClose={() => setInviteOpen(false)} />}
      </div>
    </LocaleContext.Provider>
  );
}
