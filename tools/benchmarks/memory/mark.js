/**
 * What a call of a run of the memory benchmark is marked as for a provider proxy (#1392): the
 * one definition of it, for the backend that marks a call (hosted-backend.js) and for the
 * program that reads what a proxy kept for a mark (qualify.js). It is here, and in neither,
 * so that the reader makes a request's mark by the function the call was marked by, and loads
 * no server to do it.
 */

/**
 * What a call is marked as for a proxy: the run it was made in, by the run's key (`{ task,
 * configuration, arm, seed }`), and the id of the request it was made in, or the run alone
 * where `request` is null. Every part is a lower-case id or a whole number, so the parts are
 * read back from a mark without doubt.
 */
export const markOf = ({ task, configuration, arm, seed }, request = null) =>
  [task, configuration, arm, String(seed), ...(request === null ? [] : [request])].join("/");
