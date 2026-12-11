/**
 * Sign in (#2009): one field for a credential, which daemon this is, and why the screen is
 * showing when it is not the first visit. The credential goes once, in a POST body, and is not
 * kept: the field is cleared as it is sent. The only form in the dashboard.
 */
import { useEffect, useId, useRef, type FormEvent, type JSX } from "react";
import type { Notice, SignInError } from "../controller.js";
import { ScreenTitle } from "../ui.js";

/** Why the sign-in screen is back: shown above the field and said in the live region. */
export const NOTICES: Record<Notice, string> = {
  "signed-out": "You signed out.",
  ended: "Your session ended. Sign in again.",
  restarted: "The daemon restarted. Sign in again.",
};

/** Why a sign-in failed: shown under the field and said in the live region. */
export function errorText(error: SignInError): string {
  return error === "refused"
    ? "Sign-in refused. Check the credential."
    : error === "rate-limited"
      ? "Too many attempts. Wait a minute."
      : "The daemon did not answer. Try again.";
}

export function SignIn({
  host,
  notice,
  error,
  busy,
  onSignIn,
}: {
  /** Where the page was served from: the daemon this signs in to. */
  host: string;
  notice?: Notice | undefined;
  error?: SignInError | undefined;
  busy: boolean;
  onSignIn: (credential: string) => void;
}): JSX.Element {
  const field = useRef<HTMLInputElement>(null);
  const id = useId();
  const help = `${id}-help`;
  const problem = `${id}-error`;
  const message = error ? errorText(error) : undefined;

  // On arrival focus stays where the browser puts it, so the first Tab reaches "Skip to
  // content". Only after an attempt (one that failed or ended) is focus returned to the field.
  const tried = useRef(false);
  useEffect(() => {
    if (busy) tried.current = true;
    else if (tried.current || error) field.current?.focus();
  }, [busy, error]);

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
    </div>
  );
}
