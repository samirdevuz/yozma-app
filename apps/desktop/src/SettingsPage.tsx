import { getVersion } from "@tauri-apps/api/app";
import { Check, CircleUser, CreditCard, Laptop, Lock, RefreshCw, ShieldCheck, SlidersHorizontal, Type } from "lucide-react";
import { type ReactNode, useEffect, useState } from "react";
import { AccountPanel, PlansDialog, usePlan } from "./AccountPanel";
import { HistorySync } from "./HistorySync";
import { withKeycap } from "./Keycap";
import { Select } from "./Select";
import { MicDialog } from "./MicDialog";
import { ShortcutDialog } from "./ShortcutDialog";
import { type MicDevice, type SettingKey, type Settings, account, clearHistory, deleteVoices, micDevices, setVoiceDonation, updateCheck, updateInstall } from "./api";
import { VOICE_CONSENT_VERSION } from "../../../packages/shared/src/plans";
import { LOCALES, LOCALE_NAMES, type MessageKey, useT } from "./i18n";
import { writingSample } from "./setup-flow";
import { shortcutLabel } from "./shortcut";

export type Section = "general" | "style" | "system" | "account" | "billing" | "privacy";

interface Shared {
  current: Settings;
  onChoose: (key: SettingKey, value: string) => void;
}

interface SelectProps<K extends SettingKey> extends Shared {
  setting: K;
  label: MessageKey;
  hint?: ReactNode;
  options: { value: Settings[K]; label: string }[];
}

function SelectRow<K extends SettingKey>({ setting, label, hint, current, options, onChoose }: SelectProps<K>) {
  const t = useT();
  return (
    <div className="group-row">
      <div>
        <h3>{t(label)}</h3>
        {hint && <p>{hint}</p>}
      </div>
      <Select className="wide" aria-label={t(label)} value={current[setting]} onChange={(event) => onChoose(setting, event.target.value)}>
        {options.map((option) => (
          <option key={option.value} value={option.value}>
            {option.label}
          </option>
        ))}
      </Select>
    </div>
  );
}

function ToggleRow({ label, hint, on, onChange }: { label: MessageKey; hint?: MessageKey; on: boolean; onChange: (on: boolean) => void }) {
  const t = useT();
  return (
    <div className="group-row">
      <div>
        <h3>{t(label)}</h3>
        {hint && <p>{t(hint)}</p>}
      </div>
      <button type="button" className="toggle" role="switch" aria-checked={on} aria-label={t(label)} onClick={() => onChange(!on)} />
    </div>
  );
}

function General({ current, onChoose }: Shared) {
  const t = useT();
  const shared = { current, onChoose };
  const [dialog, setDialog] = useState<"mic" | "shortcut" | null>(null);
  const [devices, setDevices] = useState<MicDevice[]>([]);

  useEffect(() => {
    micDevices()
      .then(setDevices)
      .catch(() => setDevices([]));
  }, [dialog]);

  const micName = devices.find((device) => device.id === current.mic_device)?.name ?? t("settings.micAuto");

  return (
    <>
      <h1>{t("settings.general")}</h1>
      <div className="group">
        <div className="group-row">
          <div>
            <h3>{t("settings.shortcut")}</h3>
            <p>{withKeycap(t("settings.shortcutHint"), "plain", shortcutLabel(current.hotkey))}</p>
          </div>
          <button type="button" className="btn wide" onClick={() => setDialog("shortcut")}>
            {t("settings.change")}
          </button>
        </div>
        <div className="group-row">
          <div>
            <h3>{t("settings.microphone")}</h3>
            <p>{micName}</p>
          </div>
          <button type="button" className="btn wide" onClick={() => setDialog("mic")}>
            {t("settings.change")}
          </button>
        </div>
        <SelectRow
          {...shared}
          setting="language_hints"
          label="settings.speech"
          hint={t("settings.speechNote")}
          options={[
            { value: "uz-UZ,en-US", label: t("settings.speechUzbek") },
            { value: "ru-RU,en-US", label: t("settings.speechRussian") },
          ]}
        />
        <div className="group-row">
          <div>
            <h3>{t("settings.script")}</h3>
            <p>{writingSample({ script: current.script, apostrophe: current.apostrophe })}</p>
          </div>
          <Select
            className="wide"
            aria-label={t("settings.script")}
            value={current.script === "cyrillic" ? "cyrillic" : current.apostrophe}
            onChange={(event) => {
              const choice = event.target.value;
              onChoose("script", choice === "cyrillic" ? "cyrillic" : "latin");
              if (choice !== "cyrillic") onChoose("apostrophe", choice);
            }}
          >
            <option value="new">{t("settings.scriptNew")}: ö, ğ, ş, ç</option>
            <option value="official">{t("settings.scriptOld")}: oʻ, gʻ, sh, ch</option>
            <option value="ascii">{t("settings.scriptOld")}: o', g', sh, ch</option>
            <option value="cyrillic">{t("settings.scriptCyrillic")}</option>
          </Select>
        </div>
        <SelectRow {...shared} setting="locale" label="settings.locale" options={LOCALES.map((locale) => ({ value: locale, label: LOCALE_NAMES[locale] }))} />
        <SelectRow
          {...shared}
          setting="theme"
          label="settings.theme"
          options={[
            { value: "system", label: t("settings.themeSystem") },
            { value: "light", label: t("settings.themeLight") },
            { value: "dark", label: t("settings.themeDark") },
          ]}
        />
      </div>
      {dialog === "mic" && <MicDialog current={current} onChoose={onChoose} onClose={() => setDialog(null)} />}
      {dialog === "shortcut" && <ShortcutDialog current={current} onChoose={onChoose} onClose={() => setDialog(null)} />}
    </>
  );
}

function System({ current, onChoose }: Shared) {
  const t = useT();
  return (
    <>
      <h1>{t("settings.system")}</h1>
      <h2 className="group-title">{t("settings.appGroup")}</h2>
      <div className="group">
        <ToggleRow label="settings.startup" on={current.launch_at_login === "on"} onChange={(on) => onChoose("launch_at_login", on ? "on" : "off")} />
        <SelectRow
          current={current}
          onChoose={onChoose}
          setting="bar_position"
          label="settings.barPosition"
          options={[
            { value: "bottom", label: t("settings.barBottom") },
            { value: "top", label: t("settings.barTop") },
          ]}
        />
      </div>
      <h2 className="group-title">{t("settings.soundGroup")}</h2>
      <div className="group">
        <ToggleRow label="settings.sounds" on={current.sounds === "on"} onChange={(on) => onChoose("sounds", on ? "on" : "off")} />
      </div>
    </>
  );
}

/** One choice for every app: the engine keeps a key per kind of app, so all four are set. */
export const STYLE_KEYS = ["style_personal", "style_work", "style_email", "style_other"] as const;
export type StyleRule = "formal" | "casual" | "very_casual";
export type StyleChoice = StyleRule | "own";

/** How long a description of one's own style may be; the engine's MAX_OWN_STYLE_CHARS. */
export const MAX_OWN_STYLE = 500;

/** "Official" rewrote words through a model and is gone; a choice left from it reads as Formal. */
export function styleRule(value: string): StyleRule {
  return value === "casual" || value === "very_casual" ? value : "formal";
}

/** What the menu shows: the rules, or one's own style, which a model applies. */
export function styleChoice(value: string): StyleChoice {
  return value === "own" ? "own" : styleRule(value);
}

/**
 * The engine's own rule (yozma-text, style.rs), so the sample shows what really happens: Casual
 * drops the last full stop, Very casual also the capital a sentence start gave a word.
 */
export function styled(text: string, rule: StyleRule): string {
  if (rule === "formal") return text;
  const noStop = text.endsWith(".") && !text.endsWith("..") ? text.slice(0, -1) : text;
  if (rule === "casual") return noStop;
  let out = "";
  let atStart = true;
  let afterEnd = false;
  const chars = [...noStop];
  chars.forEach((ch, index) => {
    if (/\s/u.test(ch) && afterEnd) {
      atStart = true;
      afterEnd = false;
    }
    if (atStart && /\p{L}/u.test(ch)) {
      atStart = false;
      const next = chars[index + 1] ?? "";
      out += next !== next.toLocaleLowerCase() ? ch : ch.toLocaleLowerCase();
      return;
    }
    if (/[\p{L}\p{N}]/u.test(ch)) {
      atStart = false;
      afterEnd = false;
    }
    out += ch;
    if (/[.!?…]/u.test(ch)) afterEnd = true;
  });
  return out;
}

const STYLE_LABELS: Record<StyleChoice, MessageKey> = {
  formal: "settings.styleFormal",
  casual: "settings.styleCasual",
  very_casual: "settings.styleVeryCasual",
  own: "settings.styleOwn",
};

const STYLE_BODIES: Record<StyleChoice, MessageKey> = {
  formal: "settings.styleFormalBody",
  casual: "settings.styleCasualBody",
  very_casual: "settings.styleVeryCasualBody",
  own: "settings.styleOwnBody",
};

function Style({ current, onChoose }: Shared) {
  const t = useT();
  const plan = usePlan();
  const [plansOpen, setPlansOpen] = useState(false);
  // Plus and Pro only; Free keeps the text as Formal whatever was chosen, as the engine does.
  const locked = plan === "free";
  const chosen = locked ? "formal" : styleChoice(current.style_other);
  const [described, setDescribed] = useState(current.style_own);
  useEffect(() => setDescribed(current.style_own), [current.style_own]);
  const save = () => {
    const text = described.trim();
    if (text !== current.style_own) onChoose("style_own", text);
  };
  return (
    <>
      <h1>{t("settings.style")}</h1>
      {locked && (
        <div className="style-lock" role="note">
          <Lock size={15} strokeWidth={1.6} />
          <p>{t("settings.styleLocked")}</p>
          <button type="button" className="btn" onClick={() => setPlansOpen(true)}>
            {t("usage.plans")}
          </button>
        </div>
      )}
      <div className="group">
        <div className="group-row">
          <div>
            <h3>{t("settings.style")}</h3>
            <p>{t("settings.styleHint")}</p>
          </div>
          <Select
            className="wide"
            aria-label={t("settings.style")}
            value={chosen}
            disabled={locked}
            onChange={(event) => {
              for (const key of STYLE_KEYS) onChoose(key, event.target.value);
            }}
          >
            {(Object.keys(STYLE_LABELS) as StyleChoice[]).map((rule) => (
              <option key={rule} value={rule}>
                {t(STYLE_LABELS[rule])}
              </option>
            ))}
          </Select>
        </div>
        {chosen === "own" ? (
          <div className="group-row stacked">
            <div>
              <h3>{t("settings.styleOwnLabel")}</h3>
              <p>{t(STYLE_BODIES.own)}</p>
            </div>
            <textarea
              className="field tall"
              rows={3}
              maxLength={MAX_OWN_STYLE}
              aria-label={t("settings.styleOwnLabel")}
              placeholder={t("settings.styleOwnHint")}
              value={described}
              onChange={(event) => setDescribed(event.target.value)}
              onBlur={save}
            />
            {described.trim() === "" && <p className="muted">{t("settings.styleOwnEmpty")}</p>}
          </div>
        ) : (
          <div className="group-row">
            <div>
              <h3>{t("settings.styleSample")}</h3>
              <p>{styled(t("settings.styleSampleText"), chosen)}</p>
              <p>{t(STYLE_BODIES[chosen])}</p>
            </div>
          </div>
        )}
      </div>
      {plansOpen && <PlansDialog onClose={() => setPlansOpen(false)} />}
    </>
  );
}

function Privacy({ current, onChoose }: Shared) {
  const t = useT();
  const [problem, setProblem] = useState<string | null>(null);
  const [cleared, setCleared] = useState(false);
  const [synced, setSynced] = useState(false);

  const clear = async () => {
    try {
      await clearHistory();
      setProblem(null);
      setCleared(true);
    } catch {
      setProblem(t("problem.clear"));
    }
  };

  return (
    <>
      <h1>{t("settings.privacy")}</h1>
      {problem && (
        <p className="problem" role="alert">
          {problem}
        </p>
      )}
      <div className="group">
        <SelectRow
          current={current}
          onChoose={onChoose}
          setting="retention"
          label="settings.retention"
          options={[
            { value: "never", label: t("settings.retentionNever") },
            { value: "day", label: t("settings.retentionDay") },
            { value: "month", label: t("settings.retentionMonth") },
            { value: "forever", label: t("settings.retentionForever") },
          ]}
        />
        <ToggleRow label="settings.saveAudio" hint="settings.saveAudioHint" on={current.save_audio === "on"} onChange={(on) => onChoose("save_audio", on ? "on" : "off")} />
        <ToggleRow label="settings.learnWords" hint="settings.learnWordsHint" on={current.learn_words === "on"} onChange={(on) => onChoose("learn_words", on ? "on" : "off")} />
        <div className="group-row">
          <div>
            <h3>{t("settings.clearTitle")}</h3>
            {synced && <p>{t("settings.clearSyncedHint")}</p>}
          </div>
          <button type="button" className="btn wide" disabled={cleared} onClick={() => void clear()}>
            {t(cleared ? "settings.cleared" : "dictation.clear")}
          </button>
        </div>
      </div>
      <p className="group-note">{t(synced ? "settings.privacyNoteSynced" : "settings.privacyNote")}</p>
      <HistorySync onSynced={setSynced} />
      <VoiceDonation initial={current.voice_donation === "on"} />
    </>
  );
}

/**
 * Off until someone reads what it means and says yes. The backend records every answer first;
 * a no deletes every voice already given, and deleting works without saying no.
 */
function VoiceDonation({ initial }: { initial: boolean }) {
  const t = useT();
  const [on, setOn] = useState(initial);
  const [open, setOpen] = useState<boolean | null>(null);
  const [asking, setAsking] = useState(false);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState(false);
  const [deleted, setDeleted] = useState<number | null>(null);

  useEffect(() => {
    account()
      .then((current) => setOpen(current.voiceDonationEnabled))
      .catch(() => setOpen(false));
  }, []);

  const answer = async (granted: boolean) => {
    setBusy(true);
    try {
      await setVoiceDonation(granted, VOICE_CONSENT_VERSION);
      setOn(granted);
      setProblem(false);
      setAsking(false);
      if (!granted) setDeleted(null);
    } catch {
      setProblem(true);
    } finally {
      setBusy(false);
    }
  };

  const remove = async () => {
    setBusy(true);
    try {
      setDeleted(await deleteVoices());
      setProblem(false);
    } catch {
      setProblem(true);
    } finally {
      setBusy(false);
    }
  };

  const closed = open === false && !on;
  return (
    <>
      <h2 className="group-title">{t("donate.section")}</h2>
      {problem && (
        <p className="problem" role="alert">
          {t("problem.donate")}
        </p>
      )}
      <div className="group">
        <div className="group-row">
          <div>
            <h3>{t("settings.donateVoice")}</h3>
            <p>{t(closed ? "settings.donateVoiceClosed" : "settings.donateVoiceHint")}</p>
          </div>
          <button
            type="button"
            className="toggle"
            role="switch"
            aria-checked={on}
            aria-label={t("settings.donateVoice")}
            disabled={busy || closed || open === null}
            onClick={() => (on ? void answer(false) : setAsking(true))}
          />
        </div>
        <div className="group-row">
          <div>
            <h3>{t("settings.donateDelete")}</h3>
            {deleted !== null && <p role="status">{t("settings.donateDeleted", { count: deleted })}</p>}
          </div>
          <button type="button" className="btn wide" disabled={busy || open === null} onClick={() => void remove()}>
            {t("settings.donateDeleteButton")}
          </button>
        </div>
      </div>
      {asking && (
        <div className="scrim" role="dialog" aria-modal="true" aria-labelledby="donate-title" onClick={(event) => event.target === event.currentTarget && setAsking(false)}>
          <div className="dialog donate-dialog">
            <h2 id="donate-title">{t("donate.title")}</h2>
            <ul className="donate-points">
              <li>{t("donate.what")}</li>
              <li>{t("donate.why")}</li>
              <li>{t("donate.where")}</li>
              <li>{t("donate.control")}</li>
            </ul>
            <div className="dialog-actions">
              <button type="button" className="btn outline" onClick={() => setAsking(false)}>
                {t("donate.cancel")}
              </button>
              <button type="button" className="btn solid" disabled={busy} onClick={() => void answer(true)}>
                {t("donate.agree")}
              </button>
            </div>
          </div>
        </div>
      )}
    </>
  );
}

interface SettingsSheetProps extends Shared {
  section: Section;
  onSection: (section: Section) => void;
  onClose: () => void;
}

export function SettingsSheet({ section, onSection, current, onChoose, onClose }: SettingsSheetProps) {
  const t = useT();
  const [version, setVersion] = useState("");
  const [update, setUpdate] = useState<"idle" | "checking" | "latest" | "found">("idle");
  const shared = { current, onChoose };

  const pressUpdate = async () => {
    if (update === "found") return void updateInstall();
    setUpdate("checking");
    try {
      setUpdate((await updateCheck()) ? "found" : "latest");
    } catch {
      setUpdate("idle");
    }
  };

  useEffect(() => {
    getVersion()
      .then(setVersion)
      .catch(() => setVersion(""));
  }, []);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const item = (id: Section, label: MessageKey, icon: ReactNode) => (
    <button type="button" className={section === id ? "nav-item chosen" : "nav-item"} aria-current={section === id ? "page" : undefined} onClick={() => onSection(id)}>
      {icon}
      {t(label)}
    </button>
  );

  return (
    <div className="scrim" role="dialog" aria-modal="true" aria-label={t("nav.settings")} onClick={(event) => event.target === event.currentTarget && onClose()}>
      <div className={section === "billing" ? "sheet wide-sheet" : "sheet"}>
        <nav className="sheet-side">
          <span className="overline">{t("nav.settings")}</span>
          {item("general", "settings.general", <SlidersHorizontal size={15} strokeWidth={1.6} />)}
          {item("style", "settings.style", <Type size={15} strokeWidth={1.6} />)}
          {item("system", "settings.system", <Laptop size={15} strokeWidth={1.6} />)}
          <div className="gap" />
          <span className="overline">{t("settings.account")}</span>
          {item("account", "settings.account", <CircleUser size={15} strokeWidth={1.6} />)}
          {item("billing", "settings.billing", <CreditCard size={15} strokeWidth={1.6} />)}
          {item("privacy", "settings.privacy", <ShieldCheck size={15} strokeWidth={1.6} />)}
          <span className="sheet-version">
            <span>Yozma {version && `v${version}`}</span>
            <button
              type="button"
              className={update === "checking" ? "turning" : undefined}
              aria-label={t(update === "found" ? "update.install" : update === "latest" ? "update.latest" : "update.check")}
              title={t(update === "found" ? "update.install" : update === "latest" ? "update.latest" : "update.check")}
              disabled={update === "checking"}
              onClick={() => void pressUpdate()}
            >
              {update === "latest" ? <Check size={13} strokeWidth={1.8} /> : <RefreshCw size={13} strokeWidth={1.8} />}
            </button>
          </span>
        </nav>
        <div className="sheet-body">
          {section === "general" && <General {...shared} />}
          {section === "style" && <Style {...shared} />}
          {section === "system" && <System {...shared} />}
          {section === "privacy" && <Privacy {...shared} />}
          {section === "account" && (
            <>
              <h1>{t("settings.account")}</h1>
              <AccountPanel />
            </>
          )}
          {section === "billing" && (
            <>
              <h1>{t("settings.billing")}</h1>
              <AccountPanel part="billing" />
            </>
          )}
        </div>
      </div>
    </div>
  );
}
