/**
 * The GitHub write client (#1852, experimental flag `feedback-triggers`): it creates one
 * conversation comment on a pull request, and nothing else. No edit, delete, review, merge, label
 * or ref call exists here, so the publisher cannot make one through it.
 *
 * It is built on `GitHubTransport` (one endpoint, token read per request, a write never follows a
 * redirect). `feedbackCommentPort` adapts it, with the read client's comment list, to the comment
 * publisher's port (`FeedbackCommentPort` in `@orrery/engine`), deciding from the transport's
 * failure kind whether a comment may exist:
 *
 * - created (`201` with a comment): `created`;
 * - the provider answered with a refusal (`401`, `403`, `404`, `422`, a redirect): `refused`, final;
 * - a rate limit: `refused` with the provider's retry time;
 * - a server error, a timeout, a lost connection or an answer that is not a comment: `unknown`.
 */
import { z } from "zod";
import { GitHubRequestError, GitHubTransport, type GitHubTransportOptions } from "./transport.js";
import type { GitHubReadClient } from "./read-client.js";

/** GitHub's bound on a comment body, in characters. */
export const GITHUB_COMMENT_MAX_CHARS = 65_536;

const Id = z.number().int().positive().max(Number.MAX_SAFE_INTEGER);
const CreatedCommentWire = z.object({ id: Id, node_id: z.string().min(1).max(200) });

export interface GitHubCreatedComment {
  id: number;
  nodeId: string;
}

export class GitHubCommentWriter {
  readonly transport: GitHubTransport;

  constructor(options: GitHubTransportOptions | { transport: GitHubTransport }) {
    this.transport = "transport" in options ? options.transport : new GitHubTransport(options);
  }

  /** Create a conversation comment on pull request `number` of repository `repositoryId`. */
  async createIssueComment(
    repositoryId: number,
    number: number,
    body: string,
    signal?: AbortSignal,
  ): Promise<GitHubCreatedComment> {
    if (!Id.safeParse(repositoryId).success || !Id.safeParse(number).success)
      throw new TypeError("a GitHub id is a positive safe integer");
    if (body === "" || body.length > GITHUB_COMMENT_MAX_CHARS)
      throw new RangeError(`a comment body is 1 to ${GITHUB_COMMENT_MAX_CHARS} characters`);
    const path = `/repositories/${repositoryId}/issues/${number}/comments`;
    const response = await this.transport.request({
      method: "POST",
      path,
      body: { body },
      ...(signal ? { signal } : {}),
    });
    const parsed = CreatedCommentWire.safeParse(response.data);
    if (response.status !== 201 || !parsed.success)
      throw new GitHubRequestError("invalid-response", "the answer is not a created comment", {
        method: "POST",
        path,
      });
    return { id: parsed.data.id, nodeId: parsed.data.node_id };
  }
}

/** The shapes of the comment publisher's port (`@orrery/engine`), structurally. */
export interface FeedbackCommentPortShape {
  create(
    target: { repositoryId: number; prNumber: number },
    body: string,
  ): Promise<
    { status: "created"; commentId: number } | { status: "refused"; retryAt?: number } | { status: "unknown" }
  >;
  list(target: {
    repositoryId: number;
    prNumber: number;
  }): Promise<
    | { status: "listed"; comments: { id: number; body: string; authorId?: number }[]; complete: boolean }
    | { status: "failed" }
  >;
}

/** The answers a refusal can carry; everything else may have created the comment. */
const REFUSED = new Set(["unauthorized", "forbidden", "not-found", "refused"]);

/**
 * The comment publisher's port over GitHub: `create` through the write client, `list` through the
 * read client's conversation comments with their authors' ids (at most `listLimit`; a longer list
 * is reported incomplete).
 */
export function feedbackCommentPort(
  read: GitHubReadClient,
  write: GitHubCommentWriter,
  options: { listLimit?: number } = {},
): FeedbackCommentPortShape {
  return {
    async create(target, body) {
      try {
        const created = await write.createIssueComment(target.repositoryId, target.prNumber, body);
        return { status: "created", commentId: created.id };
      } catch (error) {
        if (!(error instanceof GitHubRequestError)) return { status: "unknown" };
        // A rate limit always comes with a time from the transport; a minute when it somehow does not.
        if (error.kind === "rate-limited") return { status: "refused", retryAt: error.retryAt ?? Date.now() + 60_000 };
        if (REFUSED.has(error.kind)) return { status: "refused" };
        return { status: "unknown" };
      }
    },
    async list(target) {
      try {
        const listed = await read.issueComments(target.repositoryId, target.prNumber, {
          limit: options.listLimit ?? 1_000,
        });
        return {
          status: "listed",
          // The author's numeric id, so the publisher can require its own verified account.
          comments: listed.items.map((comment) => ({
            id: comment.id,
            body: comment.body,
            ...(comment.author ? { authorId: comment.author.id } : {}),
          })),
          complete: listed.complete,
        };
      } catch {
        return { status: "failed" };
      }
    },
  };
}
