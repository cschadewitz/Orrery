/**
 * The Views surface's words and arithmetic (#1971): how a person's views are grouped, what an
 * author is called, what the bar under a view's header says, and what a refused call says.
 * Plain functions over the protocol's own shapes, so each has a plain test.
 *
 * Everything said here is Orrery's sentence about a record the daemon keeps. Nothing is read
 * out of a spec: a view's title is the daemon's `title`, an author is the author the daemon
 * recorded from the authenticated call, and a count is a count of rows in hand.
 */
import {
  UiViewTitleParamSchema,
  type ProtocolError,
  type UiViewRevisionInfo,
  type UiViewSummary,
} from "@orrery/protocol";
import { counted } from "../ui/index.js";

export type ViewAuthor = UiViewRevisionInfo["author"];

export type ViewGroupId = "pinned" | "drafts" | "kept";

export interface ViewGroup {
  id: ViewGroupId;
  label: string;
  views: readonly UiViewSummary[];
}

const GROUP_LABELS: Readonly<Record<ViewGroupId, string>> = { pinned: "Pinned", drafts: "Drafts", kept: "Views" };

/**
 * Pinned, then Drafts, then the rest, each in the daemon's order (most recently changed
 * first). A group with nothing in it is not listed. Pinning keeps a draft, so a pinned view is
 * never also a draft; were a daemon to say both, it is listed once, under Pinned.
 */
export function groupViews(views: readonly UiViewSummary[]): readonly ViewGroup[] {
  const of: Record<ViewGroupId, UiViewSummary[]> = { pinned: [], drafts: [], kept: [] };
  for (const view of views) of[view.pinned ? "pinned" : view.status === "draft" ? "drafts" : "kept"].push(view);
  return (["pinned", "drafts", "kept"] as const)
    .filter((id) => of[id].length > 0)
    .map((id) => ({ id, label: GROUP_LABELS[id], views: of[id] }));
}

/** The views in the order the list draws them: what "the next row" means. */
export const listOrder = (views: readonly UiViewSummary[]): readonly UiViewSummary[] =>
  groupViews(views).flatMap((group) => group.views);

/**
 * Who saved a revision, as the frame and a note's lead-in say it ("Designed by …", "Note from
 * …"). The daemon records the author from the call it verified, never from the spec or the
 * request: `agent` is any save by a caller that may only propose, with the route the daemon
 * verified (`via.route`). One that came through the daemon's coordinator gateway is the
 * coordinator's, whether or not it names a thread; any other route (`credential`: a credential
 * without `ui.manage`), or a record with no route, is "an agent", because that is all the
 * record says.
 */
export function authorWords(author: ViewAuthor): string {
  switch (author.kind) {
    case "person":
      return "you";
    case "agent":
      return author.via?.route === "coordinator" ? "the coordinator" : "an agent";
    case "system":
      return "Orrery";
  }
}

/** Whether an agent, not the person, saved the revision. */
export const agentAuthored = (author: ViewAuthor): boolean => author.kind === "agent";

/** The label on a list row for what waits there, or nothing for a kept view with no proposal. */
export function rowBadge(view: UiViewSummary): { label: string; title: string } | undefined {
  if (view.status === "draft") {
    return agentAuthored(view.latest.author)
      ? { label: "agent draft", title: `Draft from ${authorWords(view.latest.author)}, not kept` }
      : { label: "draft", title: "Your draft, not kept" };
  }
  if (view.latestRevision > view.currentRevision) {
    return {
      label: agentAuthored(view.latest.author) ? "agent proposal" : "proposal",
      title: `Revision ${view.latestRevision} from ${authorWords(view.latest.author)} waits; you see revision ${view.currentRevision}`,
    };
  }
  return undefined;
}

const capital = (words: string): string => words.charAt(0).toUpperCase() + words.slice(1);

/**
 * The sentence in the bar under a view's header: what is on screen when it is not simply the
 * kept, current revision, and who proposed it. `undefined` when there is nothing to say.
 *
 * - A revision other than the current one is a preview: it says so, and that looking at it
 *   changes nothing.
 * - A draft says it is not kept, whose it is, and when the daemon removes it.
 * - A kept view with a newer revision waiting says that one waits.
 */
export function viewNotice(
  view: UiViewSummary,
  shown: Pick<UiViewRevisionInfo, "number" | "author">,
  format: (at: Date) => string,
): string | undefined {
  const by = authorWords(shown.author);
  if (shown.number !== view.currentRevision) {
    const proposed = shown.number > view.currentRevision;
    return `${proposed ? "Proposed" : "Earlier"} revision ${shown.number} from ${by}. You see revision ${view.currentRevision} until you use this one.`;
  }
  if (view.status === "draft") {
    const expires = view.expiresAt === undefined ? undefined : new Date(view.expiresAt);
    const until =
      expires === undefined || Number.isNaN(expires.getTime())
        ? ""
        : ` It is removed on ${format(expires)} unless you keep it.`;
    return `Draft from ${by}, not kept.${until}`;
  }
  if (view.latestRevision > view.currentRevision) {
    return `${capital(authorWords(view.latest.author))} proposed revision ${view.latestRevision}. Choose it under Revisions to look at it.`;
  }
  return undefined;
}

/** What deleting a view does, as the armed row's second line and the Confirm's description. */
export function deleteConsequence(view: UiViewSummary, held: number | undefined): string {
  const revisions = held === undefined ? "its revisions" : `its ${counted(held, "revision")}`;
  return `Deletes ${view.title} and ${revisions} from this daemon. It cannot be brought back.`;
}

/** What a finished delete says: that it is gone, and where copies the daemon cannot reach may remain. */
export function deletedSentence(title: string, remains: readonly string[]): string {
  const where = remains.map((place) => (place === "exported-copies" ? "exported copies" : place));
  return where.length === 0
    ? `Deleted ${title}.`
    : `Deleted ${title}. Copies may remain in ${where.join(" and ")}, which this daemon cannot reach.`;
}

/** A name a person typed, checked as the daemon will check it: one line, the spec's text rules. */
export function checkTitle(text: string): { ok: true; title: string } | { ok: false; reason: string } {
  const title = text.trim();
  if (title === "") return { ok: false, reason: "A view needs a name." };
  const parsed = UiViewTitleParamSchema.safeParse(title);
  if (parsed.success) return { ok: true, title: parsed.data };
  return { ok: false, reason: capital(parsed.error.issues[0]?.message ?? "that name cannot be used") };
}

export type ViewAct = "activate" | "pin" | "unpin" | "rename" | "delete";

const ACT_WORDS: Readonly<Record<ViewAct, string>> = {
  activate: "use that revision",
  pin: "pin the view",
  unpin: "unpin the view",
  rename: "rename the view",
  delete: "delete the view",
};

const REASONS: Readonly<Record<string, string>> = {
  missing: "the view is no longer there",
  "revision-missing": "this daemon no longer holds that revision",
  "revision-stale": "the view changed while you were looking; it has been read again",
  quota: "you hold as many views as this daemon keeps for one person",
  unchanged: "nothing would change",
};

/**
 * What a refused call says, on the view it was about. The daemon's reason, in Orrery's words
 * where it gave one this app knows (`details.reason` of `UI_VIEW_INVALID`); otherwise the
 * daemon's own message, which is a sentence about the call and never text from a spec.
 */
export function refusalSentence(act: ViewAct, error: ProtocolError): string {
  return refusalWith(`Could not ${ACT_WORDS[act]}`, REASONS, "changing views", error);
}

/**
 * The one shape every refused view call is said in: the lead, then the daemon's reason in this
 * app's words (`reasons`, by `details.reason`), or what the person's access lacks, or the
 * daemon's own message. Comments say theirs through it too (`feedback-model.ts`).
 */
export function refusalWith(
  lead: string,
  reasons: Readonly<Record<string, string>>,
  needs: string,
  error: ProtocolError,
): string {
  const details = error.details as { reason?: unknown; permission?: unknown; retryAfterMs?: unknown } | undefined;
  if (
    error.code === "UI_VIEW_INVALID" &&
    typeof details?.reason === "string" &&
    Object.hasOwn(reasons, details.reason)
  ) {
    return `${lead}: ${reasons[details.reason]}.`;
  }
  if (error.code === "UI_RATE_LIMITED") return `${lead}: this daemon is being asked too often. Try again in a moment.`;
  /* The app's own refusal (`main/ui-binding.ts`): the choice was shown under another daemon or grant. */
  if (error.code === "CONNECTION_STALE") {
    return `${lead}: the connection to the daemon changed since this was shown. Nothing was changed.`;
  }
  if (error.code === "AUTH_FORBIDDEN" || typeof details?.permission === "string") {
    return `${lead}: your access to this daemon does not include ${needs}.`;
  }
  return `${lead}: ${error.message}`;
}

/** Whether a failed read means the view is not there for this person (deleted, never theirs, never was). */
export const isMissing = (error: ProtocolError): boolean =>
  error.code === "UI_VIEW_INVALID" &&
  ["missing", "revision-missing"].includes(String((error.details as { reason?: unknown } | undefined)?.reason));
