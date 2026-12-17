/**
 * Sign in (#2009): one field for a credential, which daemon this is, and why the screen is
 * showing when it is not the first visit. The credential goes once, in a POST body, and is not
 * kept: the field is cleared as it is sent. The only form in the dashboard.
 *
 * Or ask the owner (#2018): one button asks the daemon to hold a request for this browser and
 * shows the short code the owner approves with `orrery dashboard approve <code>` (or denies).
 * Nothing is typed and nothing is in a URL. While it waits, a Cancel button stops waiting.
 */
import { useEffect, useId, useRef, type FormEvent, type JSX } from "react";
import type { Asking, Notice, SignInError } from "../controller.js";
import { ScreenTitle } from "../ui.js";

/** Why the sign-in screen is back: shown above the field and said in the live region. */
export const NOTICES: Record<Notice, string> = {
  "signing-out": "Signing out.",
  "signed-out": "You signed out.",
  "sign-out-unconfirmed": "Sign-out not confirmed: the daemon did not end this session, so it may still be live there.",
  ended: "Your session ended. Sign in again.",
  restarted: "The daemon restarted. Sign in again.",
};

/** Why a sign-in failed: shown under the field and said in the live region. */
export function errorText(error: SignInError): string {
  return error === "refused"
    ? "Sign-in refused. Check the credential."
    : error === "rate-limited"
      ? "Too many attempts. Wait a minute."
      : error === "ask-ended"
        ? "The request was denied or ran out. Ask again, or sign in with a credential."
        : "The daemon did not answer. Try again.";
}

/** What the live region says when a code is shown: the code, letter by letter, and what to do. */
export function askingText(asking: Asking): string {
  return `Waiting for the owner to approve code ${asking.code.split("").join(" ")}.`;
}

export function SignIn({
  host,
  notice,
  error,
  busy,
  onSignIn,
  asking,
  onAsk,
  onCancelAsk,
  onRetrySignOut,
}: {
  /** Where the page was served from: the daemon this signs in to. */
  host: string;
  notice?: Notice | undefined;
  error?: SignInError | undefined;
  busy: boolean;
  onSignIn: (credential: string) => void;
  /** The request waiting for the owner, while there is one (#2018). */
  asking?: Asking | undefined;
  /** Ask the owner instead; absent where the page cannot (fixture playback). */
  onAsk?: (() => void) | undefined;
  onCancelAsk?: (() => void) | undefined;
  /** Send the sign-out again, after the daemon did not confirm it. */
  onRetrySignOut?: (() => void) | undefined;
}): JSX.Element {
  const field = useRef<HTMLInputElement>(null);
  const id = useId();
  const help = `${id}-help`;
  const problem = `${id}-error`;
  const message = error ? errorText(error) : undefined;

  const askButton = useRef<HTMLButtonElement>(null);
  const cancelButton = useRef<HTMLButtonElement>(null);
  const cancelled = useRef(false);

  // On arrival focus stays where the browser puts it, so the first Tab reaches "Skip to
  // content". Only after an attempt (one that failed or ended) is focus returned to the field.
  // Asking the owner replaces the button that was pressed with the code and Cancel, so focus goes
  // to Cancel; a cancel puts it back on "Ask the owner". Neither happens without a press.
  const tried = useRef(false);
  useEffect(() => {
    if (busy) tried.current = true;
    else if (asking) {
      if (tried.current) cancelButton.current?.focus();
    } else if (cancelled.current) {
      cancelled.current = false;
      askButton.current?.focus();
    } else if (tried.current || error) field.current?.focus();
  }, [busy, error, asking]);

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const input = field.current;
    const credential = input?.value.trim() ?? "";
    if (input) input.value = "";
    if (credential) onSignIn(credential);
  };

  return (
    <div className="orrery-dash-signin">
      <ScreenTitle>Sign in</ScreenTitle>
      <p className="orrery-text-body">
        The Orrery daemon at <span className="orrery-mono">{host}</span>. Read only.
      </p>
      {notice && <p className="orrery-text-label-strong">{NOTICES[notice]}</p>}
      {notice === "sign-out-unconfirmed" && onRetrySignOut && (
        <button type="button" className="orrery-btn orrery-btn--ghost orrery-text-label" onClick={onRetrySignOut}>
          Try signing out again
        </button>
      )}
      <form className="orrery-dash-signin__form" onSubmit={submit}>
        <label htmlFor={id} className="orrery-text-label-strong">
          Credential
        </label>
        <input
          id={id}
          ref={field}
          className={`orrery-input orrery-text-mono-body${message ? " orrery-input--invalid" : ""}`}
          type="password"
          autoComplete="off"
          spellCheck={false}
          required
          disabled={busy}
          aria-invalid={message ? true : undefined}
          aria-describedby={message ? `${problem} ${help}` : help}
        />
        <p id={help} className="orrery-field__help orrery-text-caption">
          From <span className="orrery-mono">orrery auth issue</span>; a viewer credential is enough. Sent once, never
          kept.
        </p>
        {message && (
          <p id={problem} className="orrery-field__error orrery-text-caption">
            {message}
          </p>
        )}
        <button type="submit" className="orrery-btn orrery-btn--primary orrery-text-label" disabled={busy}>
          {busy ? "Signing in" : "Sign in"}
        </button>
      </form>
      {onAsk && (
        <section className="orrery-dash-signin__ask" aria-labelledby={`${id}-ask`}>
          <h2 id={`${id}-ask`} className="orrery-text-label-strong">
            Or ask the owner
          </h2>
          {asking ? (
            <>
              <p className="orrery-text-body">Ask the daemon's owner to approve this code:</p>
              <p
                className="orrery-dash-signin__code orrery-text-display orrery-mono"
                aria-label={asking.code.split("").join(" ")}
              >
                {asking.code}
              </p>
              <p className="orrery-field__help orrery-text-caption">
                In a terminal on the daemon's machine:{" "}
                <span className="orrery-mono">orrery dashboard approve {asking.code}</span>. Only this browser can use
                the approval. Waiting until{" "}
                {new Date(asking.expiresAt).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}.
              </p>
              <button
                ref={cancelButton}
                type="button"
                className="orrery-btn orrery-btn--ghost orrery-text-label"
                onClick={() => {
                  cancelled.current = true;
                  onCancelAsk?.();
                }}
              >
                Cancel
              </button>
            </>
          ) : (
            <>
              <p className="orrery-field__help orrery-text-caption">
                Ask the owner to approve this browser from a terminal. Nothing is typed here.
              </p>
              <button
                ref={askButton}
                type="button"
                className="orrery-btn orrery-text-label"
                disabled={busy}
                onClick={onAsk}
              >
                Ask the owner
              </button>
            </>
          )}
        </section>
      )}
    </div>
  );
}
