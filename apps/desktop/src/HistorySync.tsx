import { useCallback, useEffect, useState } from "react";
import { PlansDialog } from "./AccountPanel";
import {
  type HistorySyncState,
  copyText,
  historySync,
  historySyncApprove,
  historySyncNewCode,
  historySyncOff,
  historySyncOn,
  historySyncRecover,
  historySyncStartOver,
} from "./api";
import { type MessageKey, useT } from "./i18n";

const PROBLEMS: Record<string, MessageKey> = {
  wrong_code: "sync.err.wrongCode",
  offline: "sync.err.offline",
  signed_out: "sync.err.signedOut",
  full: "sync.err.full",
  plan: "sync.locked",
};

/** "123456" → "123 456", easier to compare at a glance. */
export function spacedCode(code: string): string {
  return code.length === 6 ? `${code.slice(0, 3)} ${code.slice(3)}` : code;
}

/**
 * The history on every device of the account, Plus and Pro. Sealed here before it leaves: the
 * server keeps only what it cannot open. The first device makes the key and a recovery code;
 * every other device is approved by one that has the key, after the person checks both show the
 * same six digits, or opens with the recovery code.
 */
export function HistorySync({ onSynced }: { onSynced: (on: boolean) => void }) {
  const t = useT();
  const [sync, setSync] = useState<HistorySyncState | null>(null);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [recoveryCode, setRecoveryCode] = useState<string | null>(null);
  const [plansOpen, setPlansOpen] = useState(false);
  const [typed, setTyped] = useState("");
  const [digits, setDigits] = useState<Record<string, string>>({});
  const [confirmingReset, setConfirmingReset] = useState(false);

  const fail = useCallback((error: unknown) => setProblem(t(PROBLEMS[String(error)] ?? "sync.err.failed")), [t]);

  const read = useCallback(() => {
    historySync()
      .then((next) => {
        setSync(next);
        onSynced(next.state === "on");
      })
      .catch((error) => {
        setSync(null);
        if (String(error) !== "signed_out") fail(error);
      });
  }, [fail, onSynced]);

  useEffect(read, [read]);

  const act = async (work: () => Promise<void>) => {
    setBusy(true);
    setProblem(null);
    try {
      await work();
    } catch (error) {
      fail(error);
    } finally {
      setBusy(false);
      read();
    }
  };

  if (!sync) return null;
  const on = sync.state === "on" || sync.state === "waiting";

  return (
    <>
      <h2 className="group-title">{t("sync.section")}</h2>
      {problem && (
        <p className="problem" role="alert">
          {problem}
        </p>
      )}
      <div className="group">
        <div className="group-row">
          <div>
            <h3>{t("sync.title")}</h3>
            <p>{t(sync.state === "not_on_plan" ? "sync.locked" : "sync.hint")}</p>
          </div>
          {sync.state === "not_on_plan" ? (
            <button type="button" className="btn wide" onClick={() => setPlansOpen(true)}>
              {t("usage.plans")}
            </button>
          ) : (
            <button
              type="button"
              className="toggle"
              role="switch"
              aria-checked={on}
              aria-label={t("sync.title")}
              disabled={busy}
              onClick={() =>
                void act(async () => {
                  if (on) {
                    await historySyncOff();
                    return;
                  }
                  const turned = await historySyncOn();
                  if (turned.recoveryCode) setRecoveryCode(turned.recoveryCode);
                })
              }
            />
          )}
        </div>

        {sync.state === "waiting" && (
          <>
            <div className="group-row stacked">
              <h3>{t("sync.waitingTitle")}</h3>
              <p>{t("sync.waitingHint")}</p>
              <p className="sync-code" aria-label={t("sync.waitingTitle")}>
                {spacedCode(sync.code ?? "")}
              </p>
            </div>
            <form
              className="group-row stacked"
              onSubmit={(event) => {
                event.preventDefault();
                void act(async () => {
                  await historySyncRecover(typed);
                  setTyped("");
                });
              }}
            >
              <h3>{t("sync.recoverTitle")}</h3>
              <p>{t("sync.recoverHint")}</p>
              <div className="field-row">
                <input className="field" value={typed} placeholder="ABCD-EFGH-…" autoComplete="off" spellCheck={false} onChange={(event) => setTyped(event.target.value)} />
                <button type="submit" className="btn solid" disabled={busy || typed.trim().length < 32}>
                  {t("sync.recover")}
                </button>
              </div>
            </form>
            <div className="group-row">
              <div>
                <h3>{t("sync.startOverTitle")}</h3>
                <p>{t("sync.startOverHint")}</p>
              </div>
              <button
                type="button"
                className={confirmingReset ? "btn danger wide" : "btn wide"}
                disabled={busy}
                onClick={() =>
                  confirmingReset
                    ? void act(async () => {
                        await historySyncStartOver();
                        setConfirmingReset(false);
                      })
                    : setConfirmingReset(true)
                }
              >
                {t(confirmingReset ? "sync.startOverConfirm" : "sync.startOver")}
              </button>
            </div>
          </>
        )}

        {sync.state === "on" && (
          <>
            <div className="group-row">
              <div>
                <h3>{t("sync.items", { count: sync.items })}</h3>
                {sync.limitItems !== null && <p>{t("sync.limit", { limit: sync.limitItems })}</p>}
              </div>
            </div>
            {sync.waiting.map((device) => (
              <form
                key={device.deviceId}
                className="group-row stacked"
                onSubmit={(event) => {
                  event.preventDefault();
                  void act(() => historySyncApprove(device.deviceId, (digits[device.deviceId] ?? "").replace(/\D/g, "")));
                }}
              >
                <h3>{t("sync.approveTitle", { platform: device.platform })}</h3>
                <p>{t("sync.approveHint")}</p>
                <div className="field-row">
                  <input
                    className="field"
                    inputMode="numeric"
                    maxLength={7}
                    placeholder="123 456"
                    value={digits[device.deviceId] ?? ""}
                    onChange={(event) => setDigits((old) => ({ ...old, [device.deviceId]: event.target.value }))}
                  />
                  <button type="submit" className="btn solid" disabled={busy || (digits[device.deviceId] ?? "").replace(/\D/g, "").length !== 6}>
                    {t("sync.approve")}
                  </button>
                </div>
              </form>
            ))}
            <div className="group-row">
              <div>
                <h3>{t("sync.codeTitle")}</h3>
                <p>{t(sync.recovery ? "sync.codeHint" : "sync.codeMissing")}</p>
              </div>
              <button type="button" className="btn wide" disabled={busy} onClick={() => void act(async () => setRecoveryCode(await historySyncNewCode()))}>
                {t("sync.newCode")}
              </button>
            </div>
          </>
        )}
      </div>
      {recoveryCode && <RecoveryDialog code={recoveryCode} onClose={() => setRecoveryCode(null)} />}
      {plansOpen && <PlansDialog onClose={() => setPlansOpen(false)} />}
    </>
  );
}

/** Shown once. Nothing keeps it after this: not the computer, not the server. */
function RecoveryDialog({ code, onClose }: { code: string; onClose: () => void }) {
  const t = useT();
  const [copied, setCopied] = useState(false);
  return (
    <div className="scrim" role="dialog" aria-modal="true" aria-labelledby="recovery-title">
      <div className="dialog donate-dialog">
        <h2 id="recovery-title">{t("sync.recoveryTitle")}</h2>
        <p>{t("sync.recoveryBody")}</p>
        <p className="sync-code recovery">{code}</p>
        <div className="dialog-actions">
          <button
            type="button"
            className="btn outline"
            onClick={() =>
              void copyText(code).then(
                () => setCopied(true),
                () => setCopied(false),
              )
            }
          >
            {t(copied ? "files.copied" : "files.copy")}
          </button>
          <button type="button" className="btn solid" onClick={onClose}>
            {t("sync.recoverySaved")}
          </button>
        </div>
      </div>
    </div>
  );
}
