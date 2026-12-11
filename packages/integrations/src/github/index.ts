/**
 * GitHub over REST (#1852): the transport (one endpoint, token read per request, classified
 * failures with retry guidance, conditional requests) and the read-only client on it. Write
 * clients build on `GitHubTransport` too. The reconciler scans one repository into the intake
 * journal; the poller runs it for every enrolled repository under one lease.
 */
export * from "./transport.js";
export * from "./read-client.js";
export * from "./write-client.js";
export * from "./reconciler.js";
export * from "./poller.js";
