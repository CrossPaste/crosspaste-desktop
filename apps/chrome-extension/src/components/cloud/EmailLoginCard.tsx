import { useState, useEffect, useId, useRef, type FormEvent } from "react";
import {
  AlertCircle,
  ArrowLeft,
  Cloud,
  ExternalLink,
  Loader2,
  Mail,
} from "lucide-react";
import { AppUrls } from "@/shared/app/app-urls";
import { openUrlInBrowser } from "@/shared/app/ui-support";
import {
  CloudFailureCode,
  EMAIL_CODE_LENGTH,
  EMAIL_CODE_RESEND_COOLDOWN_SECONDS,
  isValidEmail,
  isValidEmailCode,
  mapAuthStartFailureKey,
  mapAuthVerifyFailureKey,
  normalizeEmail,
  sanitizeEmailCode,
} from "@/shared/cloud";
import { useCloudState } from "@/shared/hooks/use-cloud-state";
import { useI18n } from "@/shared/i18n/use-i18n";

type LoginStep = "email" | "code";

function remainingCooldownSeconds(
  cooldownUntilMs: number | null,
  nowMs: number = Date.now(),
): number {
  if (!cooldownUntilMs || cooldownUntilMs <= nowMs) return 0;
  return Math.max(0, Math.ceil((cooldownUntilMs - nowMs) / 1000));
}

export function EmailLoginCard() {
  const t = useI18n();
  const {
    session,
    pendingEmailSignIn,
    startEmailCode,
    verifyEmailCode,
    cancelPendingSignIn,
  } = useCloudState();

  const initialPending =
    pendingEmailSignIn && pendingEmailSignIn.expiresAtMs > Date.now()
      ? pendingEmailSignIn
      : null;
  const initialCooldownUntil =
    initialPending?.cooldownUntilMs || session.resendCooldownUntil
      ? Math.max(
          initialPending?.cooldownUntilMs ?? 0,
          session.resendCooldownUntil ?? 0,
        ) || null
      : null;

  const [step, setStep] = useState<LoginStep>(() =>
    initialPending ? "code" : "email",
  );
  const [email, setEmail] = useState(
    () => initialPending?.email ?? session.resendCooldownEmail ?? "",
  );
  const [challengeId, setChallengeId] = useState<string>(
    () => initialPending?.challengeId ?? "",
  );
  const [code, setCode] = useState<string>("");

  const [emailEdited, setEmailEdited] = useState(false);
  const [emailError, setEmailError] = useState<string | null>(null);
  const [codeError, setCodeError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [resending, setResending] = useState(false);

  const [cooldownUntilMs, setCooldownUntilMs] = useState<number | null>(
    initialCooldownUntil,
  );
  const [cooldownSeconds, setCooldownSeconds] = useState<number>(() =>
    remainingCooldownSeconds(initialCooldownUntil),
  );

  const emailInputRef = useRef<HTMLInputElement | null>(null);
  const codeInputRef = useRef<HTMLInputElement | null>(null);
  const formOpGenRef = useRef<number>(0);
  const submittingRef = useRef<boolean>(false);
  const resendingRef = useRef<boolean>(false);

  useEffect(() => {
    return () => {
      formOpGenRef.current += 1;
      submittingRef.current = false;
      resendingRef.current = false;
    };
  }, []);

  const headingId = useId();
  const emailId = useId();
  const emailHintId = useId();
  const emailErrorId = useId();
  const codeId = useId();
  const codeHintId = useId();
  const codeErrorId = useId();

  // Restore pending OTP challenge after asynchronous storage hydration on Side Panel reopen.
  useEffect(() => {
    if (!pendingEmailSignIn || pendingEmailSignIn.expiresAtMs <= Date.now()) {
      return;
    }
    if (step === "email" && !emailEdited) {
      setEmail(pendingEmailSignIn.email);
      setChallengeId(pendingEmailSignIn.challengeId);
      setCooldownUntilMs((prev) =>
        Math.max(
          prev ?? 0,
          pendingEmailSignIn.cooldownUntilMs,
          session.resendCooldownUntil ?? 0,
        ),
      );
      setStep("code");
    } else if (
      step === "code" &&
      pendingEmailSignIn.email === normalizeEmail(email) &&
      pendingEmailSignIn.challengeId !== challengeId
    ) {
      setChallengeId(pendingEmailSignIn.challengeId);
      setCooldownUntilMs((prev) =>
        Math.max(prev ?? 0, pendingEmailSignIn.cooldownUntilMs),
      );
    }
  }, [
    pendingEmailSignIn,
    step,
    emailEdited,
    email,
    challengeId,
    session.resendCooldownUntil,
  ]);

  // Keep local cooldown synchronized with persisted session cooldown when it matches current email.
  useEffect(() => {
    const normalized = normalizeEmail(email);
    if (
      session.resendCooldownUntil &&
      (!session.resendCooldownEmail ||
        session.resendCooldownEmail === normalized)
    ) {
      setCooldownUntilMs((prev) =>
        Math.max(prev ?? 0, session.resendCooldownUntil ?? 0),
      );
    }
  }, [session.resendCooldownUntil, session.resendCooldownEmail, email]);

  // Live 1s countdown ticker for the 60s resend cooldown.
  useEffect(() => {
    const update = () => {
      setCooldownSeconds(remainingCooldownSeconds(cooldownUntilMs));
    };
    update();
    if (!cooldownUntilMs || cooldownUntilMs <= Date.now()) return;
    const timer = window.setInterval(update, 1000);
    return () => window.clearInterval(timer);
  }, [cooldownUntilMs]);

  // Move keyboard focus to the verification code input when entering Step 2.
  useEffect(() => {
    if (step === "code") {
      codeInputRef.current?.focus();
    }
  }, [step]);

  const handleEmailBlur = () => {
    if (!emailEdited) return;
    const normalized = normalizeEmail(email);
    if (normalized.length > 0 && !isValidEmail(normalized)) {
      setEmailError(t("account_email_invalid"));
    } else {
      setEmailError(null);
    }
  };

  const handleSendCode = async (e: FormEvent) => {
    e.preventDefault();
    if (submitting || resending || submittingRef.current || resendingRef.current) {
      return;
    }

    const normalized = normalizeEmail(email);
    if (!isValidEmail(normalized)) {
      setEmailEdited(true);
      setEmailError(t("account_email_invalid"));
      emailInputRef.current?.focus();
      return;
    }

    const opGen = ++formOpGenRef.current;
    submittingRef.current = true;
    setEmail(normalized);
    setEmailError(null);
    setCodeError(null);
    setSubmitting(true);

    const res = await startEmailCode(normalized);
    if (opGen !== formOpGenRef.current) return;
    submittingRef.current = false;
    setSubmitting(false);

    if (res.ok) {
      const waitSecs =
        res.value.retryAfterSeconds > 0
          ? res.value.retryAfterSeconds
          : EMAIL_CODE_RESEND_COOLDOWN_SECONDS;
      setChallengeId(res.value.challengeId);
      setCode("");
      setCooldownUntilMs(Date.now() + waitSecs * 1000);
      setStep("code");
      return;
    }

    if (
      res.kind === "failed" &&
      res.failure.code === CloudFailureCode.STALE_SIGN_IN
    ) {
      return;
    }

    if (res.kind === "failed") {
      if (res.failure.retryAfterSeconds && res.failure.retryAfterSeconds > 0) {
        setCooldownUntilMs(Date.now() + res.failure.retryAfterSeconds * 1000);
      }
      setEmailError(t(mapAuthStartFailureKey(res.failure)));
    } else {
      setEmailError(t("account_email_send_failed"));
    }
    emailInputRef.current?.focus();
  };

  const handleResendCode = async () => {
    if (
      resending ||
      submitting ||
      resendingRef.current ||
      submittingRef.current ||
      cooldownSeconds > 0
    ) {
      return;
    }
    const normalized = normalizeEmail(email);
    if (!isValidEmail(normalized)) return;

    const opGen = ++formOpGenRef.current;
    resendingRef.current = true;
    setResending(true);
    setCodeError(null);
    const res = await startEmailCode(normalized);
    if (opGen !== formOpGenRef.current) return;
    resendingRef.current = false;
    setResending(false);

    if (res.ok) {
      const waitSecs =
        res.value.retryAfterSeconds > 0
          ? res.value.retryAfterSeconds
          : EMAIL_CODE_RESEND_COOLDOWN_SECONDS;
      setChallengeId(res.value.challengeId);
      setCooldownUntilMs(Date.now() + waitSecs * 1000);
      codeInputRef.current?.focus();
      return;
    }

    if (
      res.kind === "failed" &&
      res.failure.code === CloudFailureCode.STALE_SIGN_IN
    ) {
      return;
    }

    if (res.kind === "failed") {
      if (res.failure.retryAfterSeconds && res.failure.retryAfterSeconds > 0) {
        setCooldownUntilMs(Date.now() + res.failure.retryAfterSeconds * 1000);
      }
      setCodeError(t(mapAuthStartFailureKey(res.failure)));
    } else {
      setCodeError(t("account_email_send_failed"));
    }
  };

  const handleVerifyCode = async (e: FormEvent) => {
    e.preventDefault();
    if (submitting || resending || submittingRef.current || resendingRef.current) {
      return;
    }

    const sanitized = sanitizeEmailCode(code);
    setCode(sanitized);
    if (!isValidEmailCode(sanitized)) {
      setCodeError(t("account_email_code_invalid"));
      codeInputRef.current?.focus();
      return;
    }

    const opGen = ++formOpGenRef.current;
    submittingRef.current = true;
    setCodeError(null);
    setSubmitting(true);

    const res = await verifyEmailCode(email, challengeId, sanitized);
    if (opGen !== formOpGenRef.current) return;
    submittingRef.current = false;
    setSubmitting(false);

    if (res.ok) {
      setCode("");
      setChallengeId("");
      return;
    }

    if (
      res.kind === "failed" &&
      res.failure.code === CloudFailureCode.STALE_SIGN_IN
    ) {
      return;
    }

    if (res.kind === "failed") {
      setCodeError(t(mapAuthVerifyFailureKey(res.failure)));
    } else {
      setCodeError(t("account_sign_in_failed"));
    }
    codeInputRef.current?.focus();
  };

  const handleChangeEmail = () => {
    formOpGenRef.current += 1;
    submittingRef.current = false;
    resendingRef.current = false;
    setSubmitting(false);
    setResending(false);
    void cancelPendingSignIn();
    setStep("email");
    setChallengeId("");
    setCode("");
    setCodeError(null);
    setEmailError(null);
    window.setTimeout(() => emailInputRef.current?.focus(), 0);
  };

  return (
    <div className="flex flex-col gap-3">
      <div className="rounded-2xl bg-m3-surface-container p-5 flex flex-col gap-4">
        <div className="flex items-start gap-3">
          <div className="flex items-center justify-center w-10 h-10 rounded-xl bg-m3-primary-container shrink-0">
            <Cloud size={20} aria-hidden="true" className="text-m3-primary" />
          </div>
          <div className="flex-1 min-w-0 flex flex-col gap-0.5">
            <h1
              id={headingId}
              className="text-base font-semibold text-m3-on-surface leading-snug"
            >
              {step === "email"
                ? t("account_email_sign_in_title")
                : t("account_email_code_title")}
            </h1>
            <p className="text-xs text-m3-on-surface-variant leading-relaxed">
              {step === "email"
                ? t("account_email_sign_in_message")
                : t("account_email_code_sent_to", email)}
            </p>
          </div>
        </div>

        {step === "email" ? (
          <form
            aria-labelledby={headingId}
            noValidate
            onSubmit={handleSendCode}
            className="flex flex-col gap-3"
          >
            <div className="flex flex-col gap-1.5">
              <label
                htmlFor={emailId}
                className="text-xs font-medium text-m3-on-surface"
              >
                {t("account_email_placeholder")}
              </label>
              <span
                id={emailHintId}
                className="text-[11px] text-m3-on-surface-variant"
              >
                {t("cloud_email_format_hint")}
              </span>
              <div className="relative">
                <Mail
                  size={15}
                  aria-hidden="true"
                  className="pointer-events-none absolute start-3 top-1/2 -translate-y-1/2 text-m3-on-surface-variant"
                />
                <input
                  ref={emailInputRef}
                  id={emailId}
                  name="email"
                  type="email"
                  required
                  value={email}
                  autoComplete="email"
                  autoCorrect="off"
                  autoCapitalize="none"
                  spellCheck={false}
                  inputMode="email"
                  enterKeyHint="next"
                  placeholder="you@example.com"
                  aria-invalid={emailError ? "true" : "false"}
                  aria-describedby={
                    emailError ? `${emailHintId} ${emailErrorId}` : emailHintId
                  }
                  onChange={(e) => {
                    setEmail(e.target.value);
                    setEmailEdited(true);
                    if (emailError) setEmailError(null);
                  }}
                  onBlur={handleEmailBlur}
                  className={`w-full min-h-[40px] ps-9 pe-3 py-2 text-sm rounded-xl bg-m3-surface text-m3-on-surface placeholder:text-m3-on-surface-variant/50 border transition-colors focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-m3-primary ${
                    emailError
                      ? "border-m3-error"
                      : "border-m3-outline-variant focus:border-m3-primary"
                  }`}
                />
              </div>

              {emailError && (
                <div
                  id={emailErrorId}
                  role="alert"
                  className="flex items-start gap-1.5 text-xs text-m3-error leading-snug pt-0.5"
                >
                  <AlertCircle
                    size={14}
                    aria-hidden="true"
                    className="shrink-0 mt-0.5"
                  />
                  <span>{emailError}</span>
                </div>
              )}
            </div>

            <button
              type="submit"
              disabled={submitting || resending}
              className="flex items-center justify-center gap-2 w-full min-h-[40px] px-4 py-2 rounded-xl text-sm font-medium bg-m3-primary text-m3-on-primary hover:opacity-95 transition-opacity disabled:opacity-60 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-m3-primary"
            >
              {submitting && (
                <Loader2 size={15} aria-hidden="true" className="animate-spin" />
              )}
              <span>{t("account_email_send_code")}</span>
            </button>
          </form>
        ) : (
          <form
            aria-labelledby={headingId}
            noValidate
            onSubmit={handleVerifyCode}
            className="flex flex-col gap-3"
          >
            <div className="flex flex-col gap-1.5">
              <label
                htmlFor={codeId}
                className="text-xs font-medium text-m3-on-surface"
              >
                {t("account_email_code_label")}
              </label>
              <span
                id={codeHintId}
                className="text-[11px] text-m3-on-surface-variant"
              >
                {t("cloud_code_input_hint")}
              </span>
              <input
                ref={codeInputRef}
                id={codeId}
                name="one-time-code"
                type="text"
                inputMode="numeric"
                autoComplete="one-time-code"
                autoCorrect="off"
                autoCapitalize="none"
                spellCheck={false}
                maxLength={EMAIL_CODE_LENGTH}
                pattern="[0-9]{6}"
                enterKeyHint="done"
                required
                value={code}
                placeholder="000000"
                aria-invalid={codeError ? "true" : "false"}
                aria-describedby={
                  codeError ? `${codeHintId} ${codeErrorId}` : codeHintId
                }
                onChange={(e) => {
                  const next = sanitizeEmailCode(e.target.value);
                  setCode(next);
                  if (codeError) setCodeError(null);
                }}
                className={`w-full min-h-[44px] px-3 py-2 text-center font-mono text-lg tracking-[0.35em] rounded-xl bg-m3-surface text-m3-on-surface placeholder:text-m3-on-surface-variant/40 border transition-colors focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-m3-primary ${
                  codeError
                    ? "border-m3-error"
                    : "border-m3-outline-variant focus:border-m3-primary"
                }`}
              />

              {codeError && (
                <div
                  id={codeErrorId}
                  role="alert"
                  className="flex items-start gap-1.5 text-xs text-m3-error leading-snug pt-0.5"
                >
                  <AlertCircle
                    size={14}
                    aria-hidden="true"
                    className="shrink-0 mt-0.5"
                  />
                  <span>{codeError}</span>
                </div>
              )}
            </div>

            <button
              type="submit"
              disabled={submitting || resending}
              className="flex items-center justify-center gap-2 w-full min-h-[40px] px-4 py-2 rounded-xl text-sm font-medium bg-m3-primary text-m3-on-primary hover:opacity-95 transition-opacity disabled:opacity-60 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-m3-primary"
            >
              {submitting && (
                <Loader2 size={15} aria-hidden="true" className="animate-spin" />
              )}
              <span>{t("account_sign_in")}</span>
            </button>

            <div className="flex items-center justify-between gap-2 pt-0.5 text-xs">
              <button
                type="button"
                onClick={handleChangeEmail}
                className="inline-flex items-center gap-1 min-h-[28px] text-m3-on-surface-variant hover:text-m3-on-surface transition-colors"
              >
                <ArrowLeft size={13} aria-hidden="true" />
                <span>{t("account_email_change")}</span>
              </button>

              <button
                type="button"
                disabled={cooldownSeconds > 0 || resending || submitting}
                onClick={() => void handleResendCode()}
                className="inline-flex items-center gap-1 min-h-[28px] font-medium text-m3-primary hover:underline underline-offset-2 disabled:text-m3-on-surface-variant disabled:no-underline disabled:opacity-70"
              >
                {resending && (
                  <Loader2 size={12} aria-hidden="true" className="animate-spin" />
                )}
                <span>
                  {cooldownSeconds > 0
                    ? t("account_email_resend_countdown", cooldownSeconds)
                    : t("account_email_resend_code")}
                </span>
              </button>
            </div>
          </form>
        )}
      </div>

      {/* Product boundary info: local history free, CrossPaste Cloud for sync */}
      <div className="rounded-2xl bg-m3-surface-container px-4 py-3.5 flex flex-col gap-2">
        <p className="text-xs font-medium text-m3-on-surface">
          {t("cloud_free_boundary_title")}
        </p>
        <p className="text-xs text-m3-on-surface-variant leading-relaxed">
          {t("cloud_free_boundary_desc")}
        </p>
        <button
          type="button"
          onClick={() => openUrlInBrowser(AppUrls.cloudUrl)}
          className="inline-flex items-center gap-1.5 w-fit min-h-[28px] text-xs font-medium text-m3-primary hover:underline underline-offset-2"
        >
          <span>{t("cloud_learn_more_action")}</span>
          <ExternalLink size={12} aria-hidden="true" />
        </button>
      </div>
    </div>
  );
}
