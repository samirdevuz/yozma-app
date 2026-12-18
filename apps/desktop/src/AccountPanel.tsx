import { Check, Plus } from "lucide-react";
import { useCallback, useContext, useEffect, useState } from "react";
import { CONTACT_EMAIL, FREE_WORDS_PER_WEEK, PLAN_MAX_DICTATION_MINUTES, PLAN_PRICE_SOM, PLAN_WORDS } from "../../../packages/shared/src/plans";
import { type Account, type AuthState, type Provider, account, authState, deleteAccount, openSalesChat, redeemPromo, signIn, signOut, updateCheck, updateInstall } from "./api";
import { type Checkout, checkoutOptions, needsUpgradeConfirmation, openCheckout } from "./billing";
import { formatDate, formatNumber, formatQuota } from "./format";
import { type Locale, LocaleContext, type Translate, useT } from "./i18n";

/** Only reads local state, so it can run often. */
const STATE_REFRESH_MS = 1500;
/** Goes to the server. The week's words do not need to be more current than this. */
const ACCOUNT_REFRESH_MS = 60_000;
/** Sent when the plan changes, so that the card in the rail does not wait for its next look. */
const ACCOUNT_CHANGED = "yozma-account-changed";

/** The login's state, read often: finishing it happens in the browser, out of our sight. */
export function useAuthState(onProblem: (message: string) => void, t: Translate) {
  const [state, setState] = useState<AuthState | null>(null);

  const read = useCallback(
    () =>
      void authState()
        .then(setState)
        .catch(() => onProblem(t("account.stateProblem"))),
    [onProblem, t],
  );

  useEffect(() => {
    read();
    const timer = setInterval(read, STATE_REFRESH_MS);
    return () => clearInterval(timer);
  }, [read]);

  return { state, read };
}

/** The profile while signed in, kept fresh without hammering the server. */
function useProfile(signedIn: boolean, onProblem: (message: string | null) => void, t: Translate) {
  const [profile, setProfile] = useState<Account | null>(null);

  const refresh = useCallback(async () => {
    try {
      setProfile(await account());
      onProblem(null);
    } catch {
      onProblem(t("account.readProblem"));
    }
  }, [onProblem, t]);

  useEffect(() => {
    if (!signedIn) {
      setProfile(null);
      return;
    }
    void refresh();
    const timer = setInterval(() => void refresh(), ACCOUNT_REFRESH_MS);
    const onChanged = () => void refresh();
    window.addEventListener(ACCOUNT_CHANGED, onChanged);
    return () => {
      clearInterval(timer);
      window.removeEventListener(ACCOUNT_CHANGED, onChanged);
    };
  }, [signedIn, refresh]);

  return profile;
}

const IGNORE = () => {};

/** The plan of whoever is signed in, or `null` while it is not known. */
export function usePlan(): string | null {
  const t = useT();
  const { state } = useAuthState(IGNORE, t);
  return useProfile(state?.signedIn ?? false, IGNORE, t)?.plan ?? null;
}

/** How many words of their own the plan keeps in the dictionary, or `null` for no limit. */
export function useDictionaryLimit(): number | null {
  const t = useT();
  const { state } = useAuthState(IGNORE, t);
  return useProfile(state?.signedIn ?? false, IGNORE, t)?.dictionaryWords ?? null;
}

/** Nothing is left until the week or the month turns. */
function wordsOut(profile: Account): boolean {
  return profile.limitWords !== null && profile.usedWords >= profile.limitWords;
}

/** The week's words in the rail, where the reference keeps its one card. */
/** The owner's announcement and a request to update, above the usage card while they last. */
export function NoticeCard() {
  const t = useT();
  const { state } = useAuthState(IGNORE, t);
  const profile = useProfile(state?.signedIn ?? false, IGNORE, t);
  const [checking, setChecking] = useState(false);
  if (!profile || (!profile.announcement && !profile.updateRequired && profile.waitlistPosition === null)) return null;
  const update = async () => {
    setChecking(true);
    try {
      if (await updateCheck()) await updateInstall();
    } finally {
      setChecking(false);
    }
  };
  return (
    <section className={profile.announcement?.kind === "maintenance" || profile.updateRequired ? "promo notice warn" : "promo notice"} role="status">
      {profile.waitlistPosition !== null && (
        <>
          <h3>{t("notice.waitlistTitle")}</h3>
          <p>{t("notice.waitlist", { position: profile.waitlistPosition })}</p>
        </>
      )}
      {profile.announcement && <p>{profile.announcement.text}</p>}
      {profile.updateRequired && (
        <>
          <p>{t("notice.update")}</p>
          <button type="button" className="btn soft" disabled={checking} onClick={() => void update()}>
            {t("notice.updateNow")}
          </button>
        </>
      )}
    </section>
  );
}

export function UsageCard({ onPlans }: { onPlans: () => void }) {
  const t = useT();
  const { state } = useAuthState(IGNORE, t);
  const profile = useProfile(state?.signedIn ?? false, IGNORE, t);
  if (!profile) return null;
  const share = profile.limitWords ? Math.min(profile.usedWords / profile.limitWords, 1) : 0;
  return (
    <section className="promo" aria-label={t("usage.title")}>
      <h3>{t("usage.title")}</h3>
      {profile.limitWords !== null && (
        <div className="bar" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(share * 100)}>
          <div style={{ width: `${share * 100}%` }} />
        </div>
      )}
      <p className="muted">{formatQuota(profile.usedWords, profile.limitWords, profile.period, t)}</p>
      {wordsOut(profile) && (
        <button type="button" className="btn soft" onClick={onPlans}>
          {t("usage.plans")}
        </button>
      )}
    </section>
  );
}

interface SignInButtonsProps {
  loginProblem: AuthState["loginProblem"];
  /** On a dark banner the second button has to stand out the other way round. */
  className?: string;
}

/** The two ways in, the same everywhere. */
export function SignInButtons({ loginProblem, className = "sign-in" }: SignInButtonsProps) {
  const t = useT();
  const [waiting, setWaiting] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);

  useEffect(() => {
    if (loginProblem) setWaiting(false);
  }, [loginProblem]);

  const start = async (provider: Provider) => {
    setProblem(null);
    try {
      await signIn(provider);
      setWaiting(true);
    } catch {
      setProblem(t("account.browserProblem"));
    }
  };

  return (
    <div className={className}>
      <button type="button" className="btn solid" onClick={() => void start("google")}>
        {t("account.google")}
      </button>
      <button type="button" className="btn solid" onClick={() => void start("telegram")}>
        {t("account.telegram")}
      </button>
      {waiting && <p className="muted">{t("account.waiting")}</p>}
      {loginProblem && !waiting && <p className="inline-problem">{t(loginProblem === "cancelled" ? "account.cancelled" : "account.failed")}</p>}
      {problem && <p className="inline-problem">{problem}</p>}
    </div>
  );
}

/** Folded into a link under the plans, the way the reference keeps it out of the way. */
function PromoLink() {
  const t = useT();
  const [open, setOpen] = useState(false);
  if (open) {
    return (
      <div className="group promo-box">
        <PromoRow />
      </div>
    );
  }
  return (
    <button type="button" className="promo-link" onClick={() => setOpen(true)}>
      {t("billing.addPromo")}
      <Plus size={14} strokeWidth={1.6} />
    </button>
  );
}

/** Someone was given a paid plan as a code, and this is where it goes. */
function PromoRow() {
  const t = useT();
  const [code, setCode] = useState("");
  const [waiting, setWaiting] = useState(false);
  const [outcome, setOutcome] = useState<"done" | "invalid" | "problem" | null>(null);

  const apply = async () => {
    setWaiting(true);
    setOutcome(null);
    try {
      await redeemPromo(code.trim());
      setCode("");
      setOutcome("done");
      window.dispatchEvent(new Event(ACCOUNT_CHANGED));
    } catch (error) {
      setOutcome(error === "invalid" ? "invalid" : "problem");
    } finally {
      setWaiting(false);
    }
  };

  return (
    <form
      className="group-row promo-row"
      onSubmit={(event) => {
        event.preventDefault();
        if (code.trim() && !waiting) void apply();
      }}
    >
      <div>
        <h3>{t("promo.title")}</h3>
        {outcome === "done" && <p className="good-note">{t("promo.done")}</p>}
        {outcome === "invalid" && <p className="inline-problem">{t("promo.invalid")}</p>}
        {outcome === "problem" && <p className="inline-problem">{t("promo.problem")}</p>}
      </div>
      <div className="row-actions">
        <input type="text" className="field promo-field" aria-label={t("promo.title")} placeholder="YOZMA-XXXX-XXXX-XXXX-XXXX" maxLength={64} spellCheck={false} autoComplete="off" value={code} onChange={(event) => setCode(event.target.value)} />
        <button type="submit" className="btn soft" disabled={!code.trim() || waiting}>
          {t("promo.apply")}
        </button>
      </div>
    </form>
  );
}

/** The plan in words, with its end date when it has one. */
function planText(profile: Account, t: Translate, locale: Locale): string {
  if (profile.plan === "free") return t("account.planFree");
  const plan = t(profile.plan === "plus" ? "account.planPlus" : profile.plan === "custom" ? "account.planCustom" : "account.planPro");
  if (profile.planUntil === null) return plan;
  return t("account.planUntil", { plan, date: formatDate(profile.planUntil, locale) });
}

type PaidPlan = "plus" | "pro";

/** What can be bought now. Never a smaller plan over a bigger one: its month would only wait behind it. */
function payable(plan: string): PaidPlan[] {
  if (plan === "free" || plan === "plus") return ["plus", "pro"];
  return plan === "pro" ? ["pro"] : [];
}

/**
 * Buying one plan. With RunPay on, one button: the browser shows its page, and the plan comes when
 * its webhook does. With only Payme and Click, their two pages; with neither, a Telegram chat.
 * Nothing is charged automatically, and Pro over Plus is asked about before anything opens.
 */
function BuyButton({ plan, profile }: { plan: PaidPlan; profile: Account }) {
  const t = useT();
  const [problem, setProblem] = useState<string | null>(null);
  const [confirming, setConfirming] = useState<Checkout | null>(null);
  const options = checkoutOptions(profile);

  const start = (checkout: Checkout) => {
    setProblem(null);
    setConfirming(null);
    openCheckout(plan, checkout).catch(() => setProblem(t(checkout === "telegram" ? "billing.chatProblem" : "pay.problem")));
  };
  const press = (checkout: Checkout) => {
    // Pro over Plus drops the days left on Plus: said here, before the browser opens.
    if (needsUpgradeConfirmation(profile.plan, plan)) setConfirming(checkout);
    else start(checkout);
  };

  return (
    <div className="plan-buy">
      {confirming ? (
        <>
          <p className="muted">{t("pay.upgrade")}</p>
          <div className="row-actions">
            <button type="button" className="btn solid" onClick={() => start(confirming)}>
              {t("pay.confirm")}
            </button>
            <button type="button" className="btn soft" onClick={() => setConfirming(null)}>
              {t("dialog.cancel")}
            </button>
          </div>
        </>
      ) : (
        <>
          <div className="row-actions">
            {options.map((option) => (
              <button key={option} type="button" className="btn solid" onClick={() => press(option)}>
                {option === "payme" ? "Payme" : option === "click" ? "Click" : t("billing.buy")}
              </button>
            ))}
          </div>
        </>
      )}
      {options.includes("runpay") && <p className="muted">{t("pay.note")}</p>}
      {problem && <p className="inline-problem">{problem}</p>}
    </div>
  );
}

type Column = { id: "free" | PaidPlan; name: string; note: string; price: string; features: string };

/** The three plans side by side, then Custom, then the promo code: what the reference shows. */
function PlanTable({ profile }: { profile: Account }) {
  const t = useT();
  const buyable = payable(profile.plan);
  const columns: Column[] = [
    {
      id: "free",
      name: t("account.planFree"),
      note: t("billing.forFree"),
      price: t("billing.free"),
      features: t("billing.freeFeatures", { words: formatNumber(FREE_WORDS_PER_WEEK), minutes: PLAN_MAX_DICTATION_MINUTES.free }),
    },
    {
      id: "plus",
      name: t("account.planPlus"),
      note: t("billing.forPlus"),
      price: t("billing.perMonth", { price: formatNumber(PLAN_PRICE_SOM.plus) }),
      features: t("billing.plusFeatures", { words: formatNumber(PLAN_WORDS.plus), minutes: PLAN_MAX_DICTATION_MINUTES.plus }),
    },
    {
      id: "pro",
      name: t("account.planPro"),
      note: t("billing.forPro"),
      price: t("billing.perMonth", { price: formatNumber(PLAN_PRICE_SOM.pro) }),
      features: t("billing.proFeatures", { words: formatNumber(PLAN_WORDS.pro), minutes: PLAN_MAX_DICTATION_MINUTES.pro }),
    },
  ];

  return (
    <>
      <div className="plan-table">
        {columns.map((column) => {
          const current = profile.plan === column.id;
          const canBuy = column.id !== "free" && buyable.includes(column.id);
          return (
            <section key={column.id} className={current ? "plan-col current" : "plan-col"} aria-label={column.name}>
              <header>
                <span className="plan-note">{column.note}</span>
                <h3>{column.name}</h3>
                <span className="plan-price">{column.price}</span>
              </header>
              <ul>
                {column.features.split("|").map((feature) => (
                  <li key={feature}>
                    <Check size={14} strokeWidth={1.8} />
                    <span>{feature}</span>
                  </li>
                ))}
              </ul>
              <footer>
                {current && <span className="plan-current">{t("billing.current")}</span>}
                {column.id !== "free" && canBuy && <BuyButton plan={column.id} profile={profile} />}
              </footer>
            </section>
          );
        })}
      </div>
      <div className="group plan-custom">
        <div className="group-row">
          <div>
            <h3>{t("billing.customTitle")}</h3>
            <p>{t("billing.customBody")}</p>
          </div>
          {profile.plan === "custom" ? (
            <span className="plan-current">{t("billing.current")}</span>
          ) : (
            <button type="button" className="btn wide" onClick={() => void openSalesChat().catch(() => {})}>
              {t("billing.contact")}
            </button>
          )}
        </div>
      </div>
      {!profile.paymentsEnabled && !profile.runpayEnabled && <p className="group-note">{t("billing.telegramNote")}</p>}
    </>
  );
}

/** The same plans as `PayRows`, bought through a Telegram chat while payments are closed. */
function SalesRows({ plans, profile }: { plans: readonly PaidPlan[]; profile: Account }) {
  const t = useT();
  return (
    <>
      {plans.map((plan) => (
        <div className="group-row" key={plan}>
          <div>
            <h3>{t("pay.plan", { plan: t(plan === "plus" ? "account.planPlus" : "account.planPro"), price: formatNumber(PLAN_PRICE_SOM[plan]), words: formatNumber(PLAN_WORDS[plan]) })}</h3>
            <p>{t("billing.telegramNote")}</p>
          </div>
          <BuyButton plan={plan} profile={profile} />
        </div>
      ))}
    </>
  );
}

/** Shown once the backend says to pay online, with whichever pages it offers. */
function PayRows({ plans, profile }: { plans: readonly PaidPlan[]; profile: Account }) {
  const t = useT();
  return (
    <>
      {plans.map((plan) => (
        <div className="group-row" key={plan}>
          <div>
            <h3>{t("pay.plan", { plan: t(plan === "plus" ? "account.planPlus" : "account.planPro"), price: formatNumber(PLAN_PRICE_SOM[plan]), words: formatNumber(PLAN_WORDS[plan]) })}</h3>
            {profile.plan === plan && <p>{t("pay.queued")}</p>}
          </div>
          <BuyButton plan={plan} profile={profile} />
        </div>
      ))}
    </>
  );
}

export function AccountPanel({ part = "account" }: { part?: "account" | "billing" }) {
  const t = useT();
  const locale = useContext(LocaleContext);
  const [problem, setProblem] = useState<string | null>(null);
  const [confirming, setConfirming] = useState(false);
  const { state, read } = useAuthState(setProblem, t);
  const signedIn = state?.signedIn ?? false;
  const profile = useProfile(signedIn, setProblem, t);

  if (!state?.available) return null;

  const leave = async () => {
    try {
      await signOut();
      read();
    } catch {
      setProblem(t("account.signOutProblem"));
    }
  };

  const removeAccount = async () => {
    try {
      await deleteAccount();
      setConfirming(false);
      read();
    } catch {
      setProblem(t("account.deleteProblem"));
    }
  };

  if (!signedIn) {
    return (
      <div className="group">
        <div className="group-row">
          <div>
            <h3>{t("account.signInTitle")}</h3>
            <p>{t("account.noPassword")}</p>
          </div>
        </div>
        <div className="group-row">
          <SignInButtons loginProblem={state.loginProblem} className="sign-row" />
        </div>
      </div>
    );
  }

  return (
    <>
      {problem && (
        <p className="problem" role="alert">
          {problem}
        </p>
      )}
      {profile && !profile.allowed && (
        <p className="problem" role="alert">
          {t("account.restricted")}
        </p>
      )}
      {part === "billing" ? (
        profile && (
          <>
            <div className="group">
              <div className="group-row">
                <div>
                  <h3>{t("usage.title")}</h3>
                  <p>{formatQuota(profile.usedWords, profile.limitWords, profile.period, t)}</p>
                </div>
                <span className="plan-name">{planText(profile, t, locale)}</span>
              </div>
            </div>
            <PlanTable profile={profile} />
            <PromoLink />
          </>
        )
      ) : (
      <div className="group">
        <div className="group-row">
          <div>
            <h3>{profile?.displayName ?? profile?.email ?? t("account.fallbackName")}</h3>
            {profile?.email && profile.displayName && <p>{profile.email}</p>}
          </div>
          <button type="button" className="btn wide" onClick={() => void leave()}>
            {t("account.signOut")}
          </button>
        </div>
        <div className="group-row">
          <div>
            <h3>{t("account.delete")}</h3>
            {confirming && <p>{t("account.deleteWarning")}</p>}
          </div>
          {confirming ? (
            <div className="row-actions">
              <button type="button" className="btn" onClick={() => setConfirming(false)}>
                {t("account.deleteNo")}
              </button>
              <button type="button" className="btn danger" onClick={() => void removeAccount()}>
                {t("account.deleteYes")}
              </button>
            </div>
          ) : (
            <button type="button" className="btn wide" onClick={() => setConfirming(true)}>
              {t("account.deleteAsk")}
            </button>
          )}
        </div>
      </div>
      )}
    </>
  );
}

/**
 * When the words ran out: when they come back, and the plans that go further. Opened by the bar's
 * button and by the card in the rail. Free is offered both plans, Plus is offered Pro, and Pro
 * only waits, since paying for Pro again would add its month after this one.
 */
export function PlansDialog({ onClose }: { onClose: () => void }) {
  const t = useT();
  const locale = useContext(LocaleContext);
  const { state } = useAuthState(IGNORE, t);
  const profile = useProfile(state?.signedIn ?? false, IGNORE, t);
  if (!profile) return null;

  const limit = formatNumber(profile.limitWords ?? 0);
  const title = !wordsOut(profile) ? t("plans.title") : t(profile.period === "week" ? "plans.weekOut" : "plans.monthOut", { limit });
  const date = formatDate(profile.resetsAt, locale);
  const offers: PaidPlan[] = profile.plan === "free" ? ["plus", "pro"] : profile.plan === "plus" ? ["pro"] : [];
  const offer = profile.plan === "free" ? t("plans.freeOffer") : profile.plan === "plus" ? t("plans.plusOffer", { words: formatNumber(PLAN_WORDS.pro) }) : t("plans.proOffer", { email: CONTACT_EMAIL });

  return (
    <div className="scrim" role="dialog" aria-modal="true" aria-label={title} onClick={(event) => event.target === event.currentTarget && onClose()}>
      <div className="dialog plans-dialog">
        <h2>{title}</h2>
        <p>{t("plans.renews", { date })}</p>
        <p>{offer}</p>
        {offers.length > 0 && (
          <div className="group">
            {profile.paymentsEnabled || profile.runpayEnabled ? <PayRows plans={offers} profile={profile} /> : <SalesRows plans={offers} profile={profile} />}
            {!profile.paymentsEnabled && <PromoRow />}
          </div>
        )}
        <div className="dialog-actions">
          <button type="button" className="btn solid" onClick={onClose}>
            {t("plans.close")}
          </button>
        </div>
      </div>
    </div>
  );
}
