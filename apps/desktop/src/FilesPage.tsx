import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { FileAudio } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { PageHead } from "./PageHead";
import {
  type Account,
  FILE_EXTENSIONS,
  FILE_PROGRESS,
  type FileDone,
  type FileFail,
  type FileProgress,
  account,
  copyText,
  fileCancel,
  fileTranscribeBytes,
  fileTranscribePath,
} from "./api";
import { asFail, clock, extensionOf, failMessage, minutes } from "./files";
import { useT } from "./i18n";

const ACCEPT = FILE_EXTENSIONS.map((extension) => `.${extension}`).join(",");

type Stage = { kind: "idle" } | { kind: "busy"; progress: FileProgress | null } | { kind: "done"; text: string } | { kind: "failed"; fail: FileFail };

/**
 * Files and voice messages to text, Plus and Pro. A file dropped on the window comes by its path;
 * one picked here is read here and its bytes go over. Either way the computer cuts it into parts
 * of at most five minutes and sends them in turn. Neither the audio nor the text is kept.
 */
export function FilesPage({ onPlans }: { onPlans: () => void }) {
  const t = useT();
  const [plan, setPlan] = useState<Account | null>(null);
  const [stage, setStage] = useState<Stage>({ kind: "idle" });
  const [over, setOver] = useState(false);
  const [copied, setCopied] = useState(false);
  const picker = useRef<HTMLInputElement>(null);
  const busy = stage.kind === "busy";
  const busyRef = useRef(false);
  busyRef.current = busy;

  const readPlan = useCallback(() => void account().then(setPlan, () => setPlan(null)), []);
  useEffect(readPlan, [readPlan]);

  const locked = plan?.files === false;

  const run = useCallback(
    async (start: () => Promise<FileDone>) => {
      if (busyRef.current) return;
      setCopied(false);
      setStage({ kind: "busy", progress: null });
      try {
        const done = await start();
        setStage({ kind: "done", text: done.text });
        if (done.secondsLeft !== null) setPlan((old) => (old ? { ...old, fileSecondsLeft: done.secondsLeft } : old));
      } catch (error) {
        setStage({ kind: "failed", fail: asFail(error) });
        readPlan();
      }
    },
    [readPlan],
  );

  // How far the computer got, as it tells.
  useEffect(() => {
    let stop: (() => void) | undefined;
    let gone = false;
    listen<FileProgress>(FILE_PROGRESS, (event) =>
      setStage((old) => (old.kind === "busy" ? { kind: "busy", progress: event.payload } : old)),
    )
      .then((unlisten) => (gone ? unlisten() : (stop = unlisten)))
      .catch(() => {});
    return () => {
      gone = true;
      stop?.();
    };
  }, []);

  // A file dropped anywhere on the window. The window hands over paths, not the files themselves.
  useEffect(() => {
    if (locked) return;
    let stop: (() => void) | undefined;
    let gone = false;
    try {
      getCurrentWebview()
        .onDragDropEvent((event) => {
          if (event.payload.type === "over" || event.payload.type === "enter") setOver(true);
          else if (event.payload.type === "leave") setOver(false);
          else if (event.payload.type === "drop") {
            setOver(false);
            const path = event.payload.paths[0];
            if (path) void run(() => fileTranscribePath(path));
          }
        })
        .then((unlisten) => (gone ? unlisten() : (stop = unlisten)))
        .catch(() => {});
    } catch {
      // Looking at the Hub in a browser: there is no window to listen to.
    }
    return () => {
      gone = true;
      stop?.();
    };
  }, [locked, run]);

  const pick = async (file: File | undefined) => {
    if (!file) return;
    const bytes = new Uint8Array(await file.arrayBuffer());
    void run(() => fileTranscribeBytes(bytes, extensionOf(file.name)));
  };

  const copy = async (text: string) => {
    try {
      await copyText(text);
      setCopied(true);
    } catch {
      setCopied(false);
    }
  };

  // A plain text file in Downloads, the way the browser part of the window saves one.
  const save = (text: string) => {
    const link = document.createElement("a");
    link.href = URL.createObjectURL(new Blob([text], { type: "text/plain;charset=utf-8" }));
    link.download = `Yozma ${new Date().toISOString().slice(0, 10)}.txt`;
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 10_000);
  };

  const left = plan?.fileSecondsLeft;
  const failed = stage.kind === "failed" ? stage.fail : null;
  const message = failed ? failMessage(failed, t) : null;
  const text = stage.kind === "done" ? stage.text : (failed?.text ?? "");

  return (
    <div className="page-inner narrow">
      <PageHead title={t("nav.files")}>{left != null && !locked && <span className="muted">{t("files.left", { minutes: minutes(left) })}</span>}</PageHead>
      <div className="page-rule" />
      {locked ? (
        <section className="promo" role="status">
          <p>{t("files.locked")}</p>
          <button type="button" className="btn soft" onClick={onPlans}>
            {t("usage.plans")}
          </button>
        </section>
      ) : (
        <>
          {message && (
            <p className="problem" role="alert">
              {message}
              {(failed?.code === "plan" || failed?.code === "quota" || failed?.code === "too_long") && (
                <button type="button" className="btn soft inline-btn" onClick={onPlans}>
                  {t("usage.plans")}
                </button>
              )}
            </p>
          )}
          {!busy && stage.kind !== "done" && (
            <section className={over ? "file-drop over" : "file-drop"}>
              <FileAudio size={28} strokeWidth={1.4} aria-hidden />
              <p className="file-drop-title">{t("files.drop")}</p>
              <p className="muted">{t("files.kinds")}</p>
              <button type="button" className="btn solid" onClick={() => picker.current?.click()}>
                {t("files.pick")}
              </button>
              <input
                ref={picker}
                type="file"
                accept={ACCEPT}
                hidden
                onChange={(event) => {
                  void pick(event.target.files?.[0]);
                  event.target.value = "";
                }}
              />
            </section>
          )}
          {busy && (
            <section className="file-drop" role="status" aria-live="polite">
              <p className="file-drop-title">
                {stage.progress?.stage === "sending"
                  ? t("files.sending", { part: stage.progress.part, parts: stage.progress.parts })
                  : t("files.reading", { time: clock(stage.progress?.seconds ?? 0) })}
              </p>
              {stage.progress?.stage === "sending" && (
                <progress max={stage.progress.parts} value={stage.progress.part - 1} aria-hidden />
              )}
              <button type="button" className="btn" onClick={() => void fileCancel()}>
                {t("files.cancel")}
              </button>
            </section>
          )}
          {text !== "" && (
            <section className="note-compose">
              {failed && <p className="muted">{t("files.partial")}</p>}
              <textarea className="note-field" rows={Math.min(18, Math.max(6, Math.ceil(text.length / 80)))} readOnly value={text} aria-label={t("nav.files")} />
              <div className="note-compose-foot">
                <button type="button" className="btn" onClick={() => setStage({ kind: "idle" })}>
                  {t("files.another")}
                </button>
                <div className="row-actions">
                  <button type="button" className="btn" onClick={() => save(text)}>
                    {t("files.save")}
                  </button>
                  <button type="button" className="btn solid" onClick={() => void copy(text)}>
                    {t(copied ? "files.copied" : "files.copy")}
                  </button>
                </div>
              </div>
            </section>
          )}
        </>
      )}
    </div>
  );
}
