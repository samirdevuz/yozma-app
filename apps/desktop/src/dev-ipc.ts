// Stand-in answers for looking at the Hub in a browser with `pnpm dev`. Never part of a build:
// main.tsx imports it only under `import.meta.env.DEV`, outside the app.
//
//   http://localhost:1420/?setup            the first-run steps
//   http://localhost:1420/?setup&signedout  the same, not signed in yet
//   http://localhost:1420/?setup&step=signIn&login=expired   or offline, or restricted
//   http://localhost:1420/?empty            a window with no dictations yet
//   http://localhost:1420/?locale=ru&theme=dark
//   http://localhost:1420/?page=settings&section=system    or account, or privacy
//   http://localhost:1420/?firstuse         the sheet after setup
//   http://localhost:1420/?page=insights    or dictionary, snippets, notes, files, transforms
//   http://localhost:1420/?page=files&files=plus   files on Plus (=free for the locked page, =fail for an error)
//   http://localhost:1420/?page=dictionary&words   with some of one's own words
//   http://localhost:1420/?invite           the invite window, as on a first visit (&trial for the Plus week)

import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import type { Account, AuthState, DictionaryWord, Insights, VoiceProfile, KeyState, LoginCheck, MicDevice, MicLevel, Note, Referral, Session, Settings, Snippet, Stats, Transform } from "./api";

const query = new URLSearchParams(location.search);
const now = Date.now();

if (query.has("invite")) localStorage.removeItem("yozma.invite-shown");
const invite: Referral = {
  enabled: true,
  mode: query.has("trial") ? "plus_trial" : "words",
  code: "K7M2QX",
  link: "https://yozma.app/?ref=K7M2QX",
  invited: 2,
  qualified: 1,
  rewardWords: 300,
  bonusWords: 300,
  trial: { friends: 3, days: 7, words: 3000, granted: false },
  canEnterCode: true,
  invitedBy: false,
};

const state: Settings = {
  language_hints: "uz-UZ,en-US",
  script: "latin",
  apostrophe: "new",
  locale: (query.get("locale") as Settings["locale"] | null) ?? "uz-Latn",
  retention: "month",
  bar_position: "bottom",
  sounds: "on",
  save_audio: "on",
  voice_donation: "off",
  learn_words: "on",
  theme: (query.get("theme") as Settings["theme"] | null) ?? "system",
  mic_device: "",
  hotkey: "vk:20",
  launch_at_login: "on",
  style_personal: "casual",
  style_work: "formal",
  style_email: "formal",
  style_other: "formal",
  style_own: "",
  cleanup: "light",
  transforms_enabled: "on",
  transform_auto: "",
  onboarded: !query.has("setup"),
};

let signedIn = !query.has("signedout");
let sessions: Session[] = query.has("empty")
  ? []
  : [
      {
        id: "a",
        state: "done",
        startedAtMs: now - 60_000,
        wordCount: 6,
        appCategory: "chat",
        errorCode: null,
        releaseToTextMs: 840,
        durationMs: 2800,
        text: "Oʻzbekiston Respublikasi poytaxti Toshkent shahri hisoblanadi.",
        hasAudio: true,
        original: "oʻzbekiston respublikasi poytaxti toshkent shahri hisoblanadi",
      },
      {
        id: "b",
        state: "copied",
        startedAtMs: now - 3_600_000,
        wordCount: 5,
        appCategory: "notes",
        errorCode: "TARGET_FOCUS_CHANGED",
        releaseToTextMs: 2100,
        durationMs: 2100,
        text: "Salom, bugun soat uchda uchrashamiz.",
        hasAudio: true,
        original: null,
      },
      {
        id: "c",
        state: "failed",
        startedAtMs: now - 90_000_000,
        wordCount: 0,
        appCategory: "other",
        errorCode: "STT_EMPTY",
        releaseToTextMs: null,
        durationMs: 3000,
        text: null,
        hasAudio: true,
        original: null,
      },
    ];

let dictionary: DictionaryWord[] = query.has("words")
  ? [
      { term: "Samir", soundsLike: [], source: "user" },
      { term: "Payme", soundsLike: ["peymi", "peyme"], source: "user" },
      { term: "Clarion", soundsLike: ["klarion"], source: "learned" },
      { term: "Toshkent", soundsLike: [], source: "seed" },
    ]
  : [
      { term: "Toshkent", soundsLike: [], source: "seed" },
      { term: "Samarqand", soundsLike: [], source: "seed" },
      { term: "Payme", soundsLike: ["peymi"], source: "seed" },
      { term: "Telegram", soundsLike: [], source: "seed" },
    ];

let snippets: Snippet[] = query.has("words") ? [{ id: 1, trigger: "manzilim", body: "Toshkent, Navoiy koʻchasi 12" }, { id: 2, trigger: "imzo", body: "Hurmat bilan,\nSamir" }] : [];

let notes: Note[] = query.has("words")
  ? [
      { id: 2, body: "Ertangi uchrashuv uchun: narxlar jadvali, Mac versiyasi, yangi bannerlar.", createdAt: Date.now() - 3_600_000, updatedAt: Date.now() - 3_600_000 },
      { id: 1, body: "Kitob gʻoyasi\nOʻzbek tilida ovoz bilan yozish haqida qisqa qoʻllanma.", createdAt: Date.now() - 86_400_000 * 2, updatedAt: Date.now() - 86_400_000 * 2 },
    ]
  : [];

const profile: Account = {
  // `?nodonation` shows the switch the way it is while the backend takes no voices.
  voiceDonationEnabled: !new URLSearchParams(location.search).has("nodonation"),
  displayName: "Sinov Akkaunti",
  email: "sinov@yozma.test",
  plan: "free",
  planUntil: null,
  usedWords: 234,
  limitWords: 1000,
  period: "week",
  resetsAt: Date.now() + 3 * 24 * 3600 * 1000,
  paymentsEnabled: query.has("pay"),
  runpayEnabled: query.has("runpay"),
  announcement: null,
  updateRequired: false,
  waitlistPosition: null,
  freeTier: true,
  allowed: true,
};

let testing = 0;

/** One second of a soft tone, so the play button has something to play in a browser. */
function toneWav(): ArrayBuffer {
  const samples = 16_000;
  const buffer = new ArrayBuffer(44 + samples * 2);
  const view = new DataView(buffer);
  const text = (offset: number, value: string) => [...value].forEach((c, i) => view.setUint8(offset + i, c.charCodeAt(0)));
  text(0, "RIFF");
  view.setUint32(4, 36 + samples * 2, true);
  text(8, "WAVEfmt ");
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);
  view.setUint16(22, 1, true);
  view.setUint32(24, 16_000, true);
  view.setUint32(28, 32_000, true);
  view.setUint16(32, 2, true);
  view.setUint16(34, 16, true);
  text(36, "data");
  view.setUint32(40, samples * 2, true);
  for (let i = 0; i < samples; i++) view.setInt16(44 + i * 2, Math.sin(i / 8) * 3000, true);
  return buffer;
}
let plansShown = false;

// `?out` has the week's words used up, `?out=plus` or `?out=pro` a paid month's.
if (query.has("out")) {
  const plan = query.get("out") || "free";
  const limit = plan === "plus" ? 12_000 : plan === "pro" ? 30_000 : 1000;
  Object.assign(profile, { plan, usedWords: limit, limitWords: limit, period: plan === "free" ? "week" : "plan" });
}
// `?dictfull` has a plan that keeps three words of one's own, so the dictionary fills up quickly.
if (query.has("dictfull")) Object.assign(profile, { dictionaryWords: 3 });
// `?files=plus` has files with 4 hours left, `?files=free` the page locked, `?files=fail` a part failing.
const files = query.get("files");
if (files !== null) Object.assign(profile, { files: files !== "free", fileSecondsLeft: files === "free" ? 0 : 4 * 3600 });
// `?sync=on` shows the history sync on with a device waiting, `?sync=waiting` this computer
// waiting, `?sync=off` off, `?sync=free` locked to Plus and Pro.
const sync = query.get("sync");
// `?waiting` has the account in line, twelfth.
if (query.has("waiting")) Object.assign(profile, { waitlistPosition: 12, allowed: false });
// `?notice` has the owner's maintenance note up and this copy too old.
if (query.has("notice")) {
  Object.assign(profile, { announcement: { kind: "maintenance", text: "Ertaga 10:00 dan 10:30 gacha texnik ishlar." }, updateRequired: true });
}

mockWindows("hub");
mockIPC((command, args) => {
  const payload = args as { key?: keyof Settings; value?: string; provider?: string; code?: string };
  if (command.startsWith("plugin:window|")) return undefined;
  switch (command) {
    case "settings":
      return { ...state };
    case "set_setting":
      if (payload.key === "onboarded") state.onboarded = true;
      else if (payload.key) Object.assign(state, { [payload.key]: payload.value });
      return undefined;
    case "recent_sessions":
      return sessions;
    case "session_audio":
      return toneWav();
    case "export_session_audio":
      return "C:\\Users\\Sinov\\Downloads\\Yozma.wav";
    case "delete_session":
      sessions = sessions.filter((session) => session.id !== (args as { id: string }).id);
      return undefined;
    case "restore_original": {
      const session = sessions.find((one) => one.id === (args as { id: string }).id);
      if (!session?.original) return null;
      Object.assign(session, { text: session.original, original: null });
      return session.text;
    }
    case "retry_session": {
      const session = sessions.find((one) => one.id === (args as { id: string }).id);
      if (!session) throw "no audio";
      Object.assign(session, { text: "Qayta yozilgan matn.", state: session.state === "failed" ? "copied" : session.state, errorCode: null });
      return session.text;
    }
    case "send_feedback":
      return undefined;
    case "stats":
      return {
        voiceProfileWords: 2000,
        words: query.has("words") ? Number(query.get("words")) : sessions.reduce((sum, session) => sum + session.wordCount, 0),
        speakingMs: sessions.reduce((sum, session) => sum + session.durationMs, 0),
        days: query.has("empty") ? [] : [Math.floor(now / 86_400_000)],
      } satisfies Stats;
    case "insights": {
      const today = Math.floor(now / 86_400_000);
      // `?words=1200` shows the voice profile still locked.
      const said = Number(query.get("words") ?? 3412);
      return {
        words: said,
        speakingMs: 1_420_000,
        fixes: 86,
        dictionaryFixes: 19,
        hours: Array.from({ length: 24 }, (_, hour) => (hour >= 9 && hour <= 22 ? 40 + ((hour * 37) % 90) : 0)),
        voiceProfileWords: 2000,
        savedHours: 1.1,
        days: [0, 1, 2, 5, 6, 9, 16, 23, 30, 45].map((ago, index) => ({ day: today - ago, words: 40 + index * 30 })),
        apps: [
          { category: "chat", words: 1800 },
          { category: "browser", words: 900 },
          { category: "office", words: 500 },
          { category: "ai", words: 212 },
        ],
      } satisfies Insights;
    }
    case "voice_profile":
      return query.has("nohistory")
        ? ({ dictations: 0, words: 0, sentences: 0, topWord: null, catchphrase: null, mostFixed: null } satisfies VoiceProfile)
        : ({
            dictations: 214,
            words: 2980,
            sentences: 301,
            topWord: { text: "loyiha", count: 41 },
            catchphrase: { text: "ertaga gaplashamiz", count: 9 },
            mostFixed: { text: "Payme", count: 12 },
          } satisfies VoiceProfile);
    case "pace_rank":
      return query.has("rank") ? Number(query.get("rank")) : null;
    case "dictionary_list":
      return dictionary;
    case "dictionary_add":
      if (profile.dictionaryWords != null && dictionary.filter((word) => word.source !== "seed").length >= profile.dictionaryWords) {
        throw new Error("DICTIONARY_FULL");
      }
      dictionary = [{ term: (args as { term: string }).term, soundsLike: (args as { soundsLike: string[] }).soundsLike, source: "user" }, ...dictionary];
      return undefined;
    case "dictionary_delete":
      dictionary = dictionary.filter((word) => word.term !== (args as { term: string }).term);
      return undefined;
    case "dictionary_import":
      return (args as { words: unknown[] }).words.length;
    case "notes_list":
      return notes;
    case "note_save": {
      const { id, body } = args as { id: number | null; body: string };
      const now = Date.now();
      if (id === null) {
        const fresh = { id: notes.reduce((top, note) => Math.max(top, note.id), 0) + 1, body, createdAt: now, updatedAt: now };
        notes = [fresh, ...notes];
        return fresh.id;
      }
      notes = [{ ...notes.find((note) => note.id === id)!, body, updatedAt: now }, ...notes.filter((note) => note.id !== id)];
      return id;
    }
    case "note_delete":
      notes = notes.filter((note) => note.id !== (args as { id: number }).id);
      return undefined;
    case "open_sales_chat":
    case "open_try_place":
      return undefined;
    case "snippets_list":
      return snippets;
    case "snippet_save":
      snippets = [...snippets, { id: snippets.length + 1, trigger: (args as { trigger: string }).trigger, body: (args as { body: string }).body }];
      return undefined;
    case "snippet_delete":
      snippets = snippets.filter((snippet) => snippet.id !== (args as { id: number }).id);
      return undefined;
    case "transforms_list":
      return [
        { key: "polish", name: "", custom: false, digit: 1, prompt: "" },
        { key: "formal", name: "", custom: false, digit: 2, prompt: "" },
        { key: "script", name: "", custom: false, digit: 3, prompt: "" },
      ] satisfies Transform[];
    case "transform_save":
    case "transform_delete":
    case "transforms_reset":
      return undefined;
    case "mic_devices":
      return [
        { id: "usb", name: "(SHUNCCM) (USB)" },
        { id: "headset", name: "Pro2 Hands-Free AG Audio (Bluetooth)" },
      ] satisfies MicDevice[];
    case "update_ready":
      return query.has("update") ? "0.1.1" : null;
    case "update_check":
      return query.has("update") ? "0.1.1" : null;
    case "update_install":
      return null;
    case "latency":
      return { count: sessions.length, p50Ms: 840, p95Ms: 2100 };
    case "clear_history":
      sessions = [];
      return undefined;
    case "auth_state":
      return { available: true, signedIn, loginProblem: null } satisfies AuthState;
    case "sign_in":
      setTimeout(() => {
        signedIn = true;
      }, 800);
      return undefined;
    case "account":
      return { ...profile };
    case "voice_donation_set":
      state.voice_donation = (args as { granted: boolean }).granted ? "on" : "off";
      return undefined;
    case "voice_delete":
      return 3;
    case "take_plans_request": {
      // `?plans` shows the dialog once, the way the bar's button does.
      const asked = query.has("plans") && !plansShown;
      plansShown = true;
      return asked;
    }
    case "open_legal_page":
    case "record_survey":
    case "record_consent":
    case "pay_for_plan":
      return undefined;
    case "redeem_promo":
      if (payload.code?.toUpperCase().includes("SINOV")) {
        Object.assign(profile, { plan: "pro", planUntil: Date.now() + 30 * 24 * 3600 * 1000, limitWords: 30_000, period: "plan" });
        return { ...profile };
      }
      throw "invalid";
    case "referral":
      return { ...invite };
    case "enter_referral":
      if (payload.code?.toUpperCase().includes("SINOV")) {
        Object.assign(invite, { canEnterCode: false, invitedBy: true });
        return { ...invite };
      }
      throw "invalid";
    case "check_login":
      if (query.get("login") === "expired") {
        signedIn = false;
        return { status: "noLogin" } satisfies LoginCheck;
      }
      if (query.get("login") === "offline") return { status: "noAnswer" } satisfies LoginCheck;
      if (query.get("login") === "restricted") return { status: "verified", account: { ...profile, allowed: false } } satisfies LoginCheck;
      return { status: "verified", account: profile } satisfies LoginCheck;
    case "sign_out":
    case "delete_account":
      signedIn = false;
      return undefined;
    case "mic_level":
      return { level: 0.25 + 0.25 * Math.sin(Date.now() / 160), failure: query.get("micfail") } satisfies MicLevel;
    case "key_state": {
      testing += 1;
      const phase = testing % 30;
      return { held: phase > 10 && phase < 22, presses: testing > 10 ? 1 : 0 } satisfies KeyState;
    }
    case "plugin:app|version":
      return "0.3.2";
    case "file_transcribe_path":
    case "file_transcribe_bytes":
      return new Promise((resolve, reject) =>
        setTimeout(() => {
          if (files === "fail") reject({ code: "offline", text: "Assalomu alaykum, bugungi uçraşuv", seconds: 0, left: 0 });
          else resolve({ text: "Assalomu alaykum. Bugungi uçraşuvda yangi tariflarni muhokama qildik.", seconds: 42, secondsLeft: 4 * 3600 - 42 });
        }, 1500),
      );
    case "history_sync":
      if (sync === null) throw "signed_out";
      return {
        state: sync === "free" ? "not_on_plan" : sync === "waiting" ? "waiting" : sync === "on" ? "on" : "off",
        code: sync === "waiting" ? "482913" : null,
        waiting: sync === "on" ? [{ deviceId: "d-2", platform: "android", registeredAt: now }] : [],
        recovery: true,
        items: 1284,
        limitItems: 10000,
      };
    case "history_sync_on":
      return { kind: "first", recoveryCode: "K7M2-QXAB-4ZTR-9PLW-HN3C-E6YD-RU5S-VB2F", code: null };
    case "history_sync_new_code":
      return "TQ4M-8XNA-WZ3K-P7RC-JD2E-5LHY-UB6V-SG9F";
    case "history_sync_approve":
    case "history_sync_recover":
    case "history_sync_off":
    case "history_sync_start_over":
      return undefined;
    case "file_cancel":
    case "copy_text":
    case "mic_test_start":
    case "mic_test_stop":
    case "open_mic_settings":
    case "key_test_start":
    case "key_test_stop":
    case "shortcut_capture_start":
    case "shortcut_capture_stop":
    case "open_keyboard_settings":
      return undefined;
    case "shortcut_capture_take":
      return null;
    case "fn_key_free":
      return query.get("fn") !== "busy";
    default:
      throw new Error(`no stand-in for ${command}`);
  }
});
