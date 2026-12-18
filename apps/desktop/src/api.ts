import { invoke } from "@tauri-apps/api/core";
import type { Locale } from "./i18n";
import { parseWords } from "./words";

export interface Session {
  id: string;
  state: string;
  startedAtMs: number;
  wordCount: number;
  appCategory: string;
  errorCode: string | null;
  releaseToTextMs: number | null;
  durationMs: number;
  text: string | null;
  /** The audio is kept, so it can be played, saved or transcribed again. */
  hasAudio: boolean;
  /** The text before cleanup or a style, when it differs. */
  original: string | null;
}

export interface Latency {
  count: number;
  p50Ms: number;
  p95Ms: number;
}

export interface Settings {
  language_hints: "uz-UZ,en-US" | "ru-RU,en-US";
  script: "latin" | "cyrillic";
  apostrophe: "new" | "official" | "ascii";
  locale: Locale;
  retention: "never" | "day" | "month" | "forever";
  bar_position: "bottom" | "top";
  sounds: "on" | "off";
  save_audio: "on" | "off";
  /** Donating voices. Only `setVoiceDonation` changes it, after the backend has the answer. */
  voice_donation: "on" | "off";
  /** Learning a word when someone fixes it in the field right after a dictation. */
  learn_words: "on" | "off";
  theme: "system" | "light" | "dark";
  /** Empty means whatever Windows has as its default. */
  mic_device: string;
  /** `vk:<code>`, `mouse:x1` or `mouse:x2`. */
  hotkey: string;
  launch_at_login: "on" | "off";
  style_personal: string;
  style_work: string;
  style_email: string;
  style_other: string;
  /** What the person wrote for their own style. */
  style_own: string;
  cleanup: "none" | "light" | "medium";
  transforms_enabled: "on" | "off";
  /** Which transform runs on every dictation. Empty means none. */
  transform_auto: string;
  onboarded: boolean;
}

export type SettingKey = Exclude<keyof Settings, "onboarded" | "voice_donation">;

export interface AuthState {
  available: boolean;
  signedIn: boolean;
  loginProblem: "cancelled" | "failed" | null;
}

export interface Account {
  displayName: string | null;
  email: string | null;
  plan: string;
  /** When a plan given by a promo code ends, if it does. */
  planUntil: number | null;
  usedWords: number;
  limitWords: number | null;
  /** A free week, or a paid month. */
  period: "week" | "plan";
  /** When this week's or month's words start over, in milliseconds since the epoch. */
  resetsAt: number;
  /** Legacy Payme/Click checkout. RunPay takes precedence when both are on. */
  paymentsEnabled: boolean;
  runpayEnabled?: boolean;
  freeTier: boolean;
  allowed: boolean;
  /** Whether the backend takes donated voices at all right now. */
  voiceDonationEnabled: boolean;
  /** A short note from the owner, already in the person's language. */
  announcement: { kind: "info" | "maintenance"; text: string } | null;
  /** This copy is older than the owner allows. */
  updateRequired: boolean;
  /** The place in line while Yozma is not yet open to this account. */
  waitlistPosition: number | null;
  /** This account went through the setup on a computer before, this one or another. */
  onboardedDesktop?: boolean;
  /** How many words of their own the plan keeps in the dictionary. Missing or `null` is no limit. */
  dictionaryWords?: number | null;
  /** Files and voice messages to text, Plus and Pro. Missing or null when the backend did not say. */
  files?: boolean | null;
  /** Seconds of files left this month. Null is no limit, or not known. */
  fileSecondsLeft?: number | null;
}

/** The backend's word on the login kept in Windows, which on its own proves nothing. */
export type LoginCheck = { status: "verified"; account: Account } | { status: "noLogin" } | { status: "noAnswer" };

export interface MicLevel {
  level: number;
  failure: string | null;
}

export interface KeyState {
  held: boolean;
  presses: number;
}

export interface MicDevice {
  id: string;
  name: string;
}

export interface Stats {
  words: number;
  speakingMs: number;
  /** Local days with a dictation, newest first. */
  days: number[];
  /** How many words open the voice profile. */
  voiceProfileWords: number;
}

export interface Insights {
  words: number;
  speakingMs: number;
  fixes: number;
  /** Of `fixes`, the ones the dictionary made. */
  dictionaryFixes: number;
  /** Words said in each local hour of the day, midnight first. */
  hours: number[];
  /** How many words open the voice profile. */
  voiceProfileWords: number;
  savedHours: number;
  /** Local days with a dictation. */
  days: { day: number; words: number }[];
  apps: { category: string; words: number }[];
}

export interface Counted {
  text: string;
  count: number;
}

/** Read from the history kept on this computer; nothing of it is kept or sent. */
export interface VoiceProfile {
  /** Kept dictations it was read from. Zero when no history is kept. */
  dictations: number;
  words: number;
  sentences: number;
  topWord: Counted | null;
  catchphrase: Counted | null;
  mostFixed: Counted | null;
}

export interface DictionaryWord {
  term: string;
  soundsLike: string[];
  /** `learned` is a word Yozma picked up from someone correcting a dictation. */
  source: "user" | "seed" | "learned";
}

export interface Snippet {
  id: number;
  trigger: string;
  body: string;
}

export interface Transform {
  key: string;
  name: string;
  custom: boolean;
  /** The digit in Win+Alt+digit. */
  digit: number | null;
  prompt: string;
}

export interface Note {
  id: number;
  body: string;
  createdAt: number;
  updatedAt: number;
}

/** This account's invite code and link, and what inviting has earned so far. */
export interface Referral {
  enabled: boolean;
  /** `words` gives both friends words; `plus_trial` gives the inviter a Plus week after a few friends. */
  mode: "words" | "plus_trial";
  code: string;
  link: string;
  invited: number;
  qualified: number;
  rewardWords: number;
  bonusWords: number;
  trial: { friends: number; days: number; words: number; granted: boolean };
  /** A friend's code can still be typed in: in the first days, and only once. */
  canEnterCode: boolean;
  invitedBy: boolean;
}

export type Provider = "google" | "telegram";

export const recentSessions = () => invoke<Session[]>("recent_sessions");
export const latency = () => invoke<Latency>("latency");
export const stats = (utcOffsetMinutes: number) => invoke<Stats>("stats", { utcOffsetMinutes });
export const micDevices = () => invoke<MicDevice[]>("mic_devices");
export const insights = (utcOffsetMinutes: number) => invoke<Insights>("insights", { utcOffsetMinutes });
export const voiceProfile = () => invoke<VoiceProfile>("voice_profile");
/** The share of people at least as fast, in percent; null while too few can be compared. */
export const paceRank = () => invoke<number | null>("pace_rank");
export const dictionaryList = () => invoke<DictionaryWord[]>("dictionary_list");
export const dictionaryAdd = (term: string, soundsLike: string[]) => invoke<void>("dictionary_add", { term, soundsLike });
export const dictionaryDelete = (term: string) => invoke<void>("dictionary_delete", { term });
/** True once after the bar's "plans" button was pressed. */
export const takePlansRequest = () => invoke<boolean>("take_plans_request");
export const dictionaryImport = (text: string) => invoke<number>("dictionary_import", { words: parseWords(text) });
export const snippetsList = () => invoke<Snippet[]>("snippets_list");
export const snippetSave = (id: number | null, trigger: string, body: string) => invoke<void>("snippet_save", { id, trigger, body });
export const snippetDelete = (id: number) => invoke<void>("snippet_delete", { id });
export const notesList = () => invoke<Note[]>("notes_list");
export const noteSave = (id: number | null, body: string) => invoke<number>("note_save", { id, body });
export const noteDelete = (id: number) => invoke<void>("note_delete", { id });
/** Telegram contact for Custom and when online checkout is unavailable. */
export const openSalesChat = () => invoke<void>("open_sales_chat");
/** Opens ChatGPT, a new Google Doc or a Gmail draft for the first try; the app holds the addresses. */
export const openTryPlace = (place: "ai" | "document" | "email" | "message" | "note" | "post") => invoke<void>("open_try_place", { place });
export const transformsList = () => invoke<Transform[]>("transforms_list");
export const transformSave = (key: string | null, name: string, digit: number | null, prompt: string) => invoke<void>("transform_save", { key, name, digit, prompt });
export const transformDelete = (key: string) => invoke<void>("transform_delete", { key });
export const transformsReset = () => invoke<void>("transforms_reset");
/** The version waiting to be installed, if any. */
export const updateReady = () => invoke<string | null>("update_ready");
export const updateInstall = () => invoke<void>("update_install");
export const updateCheck = () => invoke<string | null>("update_check");
export const settings = () => invoke<Settings>("settings");
export const setSetting = (key: SettingKey, value: string) => invoke<void>("set_setting", { key, value });
export const finishSetup = () => invoke<void>("set_setting", { key: "onboarded", value: "1" });
/** WAV bytes of a kept dictation. */
export const sessionAudio = (id: string) => invoke<ArrayBuffer>("session_audio", { id });
/** Saves the audio into Downloads and says where. */
export const exportSessionAudio = (id: string, name: string) => invoke<string>("export_session_audio", { id, name });
export const deleteSession = (id: string) => invoke<void>("delete_session", { id });
/** The text from before cleanup becomes the one kept; `null` when there is none. */
export const restoreOriginal = (id: string) => invoke<string | null>("restore_original", { id });
/** Transcribes a kept dictation again; the words are not counted a second time. */
export const retrySession = (id: string) => invoke<string>("retry_session", { id });
export const sendFeedback = (transcript: string, expected: string) => invoke<void>("send_feedback", { transcript, expected });
export const copyText = (text: string) => invoke<void>("copy_text", { text });
export const clearHistory = () => invoke<void>("clear_history");
export const authState = () => invoke<AuthState>("auth_state");
export const signIn = (provider: Provider) => invoke<void>("sign_in", { provider });
export const account = () => invoke<Account>("account");
/** A no also deletes every voice already given. */
export const setVoiceDonation = (granted: boolean, version: string) => invoke<void>("voice_donation_set", { granted, version });
export const deleteVoices = () => invoke<number>("voice_delete");
/** Rejects with `invalid` when the code cannot be used, and with anything else when it could not be checked. */
export const redeemPromo = (code: string) => invoke<Account>("redeem_promo", { code });
export const referral = () => invoke<Referral>("referral");
/** Rejects with `invalid` when the code cannot be used, and with anything else when it could not be checked. */
export const enterReferral = (code: string) => invoke<Referral>("enter_referral", { code });
export const openLegalPage = (page: "terms" | "privacy") => invoke<void>("open_legal_page", { page });
export const recordConsent = (version: string) => invoke<void>("record_consent", { version });
export const recordSurvey = (source: string | null, uses: string[], role: string | null) => invoke<void>("record_survey", { source, uses, role });
export type PaymentProvider = "runpay" | "payme" | "click";
export const payForPlan = (plan: "plus" | "pro", provider: PaymentProvider) => invoke<void>("pay_for_plan", { plan, provider });
export const checkLogin = () => invoke<LoginCheck>("check_login");
export const signOut = () => invoke<void>("sign_out");
export const deleteAccount = () => invoke<void>("delete_account");
export const micTestStart = () => invoke<void>("mic_test_start");
export const micTestStop = () => invoke<void>("mic_test_stop");
export const micLevel = () => invoke<MicLevel>("mic_level");
export const openMicSettings = () => invoke<void>("open_mic_settings");
export const keyTestStart = () => invoke<void>("key_test_start");
export const keyTestStop = () => invoke<void>("key_test_stop");
export const keyState = () => invoke<KeyState>("key_state");
export const shortcutCaptureStart = () => invoke<void>("shortcut_capture_start");
export const shortcutCaptureStop = () => invoke<void>("shortcut_capture_stop");
/** The key pressed since capturing began, as the keyboard hook numbers it. */
export const shortcutCaptureTake = () => invoke<number | null>("shortcut_capture_take");
/** On a Mac: whether macOS leaves Fn alone. Elsewhere always true. */
export const fnKeyFree = () => invoke<boolean>("fn_key_free");
export const openKeyboardSettings = () => invoke<void>("open_keyboard_settings");

/** What the backend said about a file: its text and the plan's seconds left after it. */
export interface FileDone {
  text: string;
  seconds: number;
  secondsLeft: number | null;
}

export type FileFailCode =
  | "plan"
  | "quota"
  | "too_long"
  | "unsupported"
  | "broken"
  | "empty"
  | "cancelled"
  | "offline"
  | "signed_out"
  | "busy"
  | "failed";

/** `text` is what came back before a stop. `seconds` and `left` come with too_long. */
export interface FileFail {
  code: FileFailCode;
  text: string;
  seconds: number;
  left: number;
}

export interface FileProgress {
  stage: "reading" | "sending";
  part: number;
  parts: number;
  seconds: number;
}

export const FILE_PROGRESS = "file-progress";
/** What the computer can read. Telegram's voice messages are .ogg (opus). */
export const FILE_EXTENSIONS = ["mp3", "m4a", "aac", "mp4", "ogg", "oga", "opus", "webm", "flac", "wav", "aiff", "caf"] as const;

export const fileTranscribePath = (path: string) => invoke<FileDone>("file_transcribe_path", { path });
export const fileTranscribeBytes = (bytes: Uint8Array, extension: string) =>
  invoke<FileDone>("file_transcribe_bytes", bytes, { headers: { "x-file-extension": extension } });
export const fileCancel = () => invoke<void>("file_cancel");

/** The dictation history on the account's other devices, sealed on the devices. Plus and Pro. */
export interface HistorySyncState {
  state: "not_on_plan" | "off" | "waiting" | "on";
  /** While waiting: the six digits to match on a device that has the key. */
  code: string | null;
  /** Devices of the account waiting for this one to approve them. */
  waiting: { deviceId: string; platform: string; registeredAt: number }[];
  recovery: boolean;
  items: number;
  limitItems: number | null;
}

export interface TurnedOn {
  kind: "first" | "joined" | "waiting";
  /** Only on the account's first device, shown once. */
  recoveryCode: string | null;
  code: string | null;
}

/** plan, wrong_code, no_key, full, offline, signed_out or failed. */
export type HistorySyncFail = string;

export const historySync = () => invoke<HistorySyncState>("history_sync");
export const historySyncOn = () => invoke<TurnedOn>("history_sync_on");
export const historySyncApprove = (deviceId: string, code: string) => invoke<void>("history_sync_approve", { deviceId, code });
export const historySyncRecover = (code: string) => invoke<void>("history_sync_recover", { code });
export const historySyncNewCode = () => invoke<string>("history_sync_new_code");
export const historySyncOff = () => invoke<void>("history_sync_off");
export const historySyncStartOver = () => invoke<void>("history_sync_start_over");
