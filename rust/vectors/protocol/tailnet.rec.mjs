// Reading the user's own tailnet: which machines a remote can be bound to, where a bound one is now,
// and which Tailscale releases may front the ingress listener. Names and addresses are invented.
import {
  checkIngressTailscale,
  parseTailnetStatus,
  parseTailscaleVersions,
  tailnetHostResolver,
  tailnetHttpsEnabled,
  tailnetLoginOrigins,
  tailscaleServeArgs,
} from "../../../packages/protocol/src/tailnet.ts";

const TAIL = "example-tailnet.ts.net";
const peer = (id, name, more = {}) => ({
  ID: id,
  HostName: name,
  DNSName: `${name}.${TAIL}.`,
  OS: "linux",
  UserID: 101,
  TailscaleIPs: ["100.101.102.103", "fd7a:115c:a1e0::1"],
  Online: true,
  ...more,
});
const status = (peers, more = {}) =>
  JSON.stringify({
    Version: "1.92.0",
    BackendState: "Running",
    Self: { ID: "nSELF1CNTRL", DNSName: `laptop.${TAIL}.`, OS: "windows" },
    MagicDNSSuffix: TAIL,
    Peer: Object.fromEntries(peers.map((entry, index) => [`nodekey:${index}`, entry])),
    ...more,
  });

const STATUSES = {
  "one machine": status([peer("nAbC123CNTRL", "build-1")]),
  "sorted by name": status([
    peer("n1", "gpu.other"),
    peer("n2", "ci"),
    peer("n3", "Desk-2"),
    peer("n4", "desk-10"),
    peer("n5", "desk"),
    peer("n6", "a-b"),
    peer("n7", "ab"),
    peer("n8", "1st"),
  ]),
  "hidden machines": status([peer("n1", "visitor", { ShareeNode: true }), peer("n2", "kept", { ShareeNode: "yes" })]),
  "this machine": status([peer("nSELF1CNTRL", "other"), peer("n2", "laptop")]),
  "no own node": status([peer("n1", "one")], { Self: null }),
  "a malformed own node": status([peer("bad", "one")], { Self: { ID: "b d", DNSName: "" } }),
  Headscale: status([peer("17", "x", { DNSName: "build-1.tail.example.org." })], { CurrentTailnet: null }),
  "malformed machines": status([
    peer("bad id;rm", "x"),
    peer("n".repeat(65), "long-id"),
    peer("n".repeat(64), "longest-id"),
    peer(17, "a-number"),
    peer("nNoName", "x", { DNSName: "" }),
    peer("nDot", "x", { DNSName: "." }),
    peer("nDots", "x", { DNSName: "a..b." }),
    peer("nTwoDots", "x", { DNSName: "a.b.." }),
    peer("nDash", "x", { DNSName: "-a.b." }),
    peer("nEndDash", "x", { DNSName: "a-.b." }),
    peer("nUnder", "x", { DNSName: "a_b.c." }),
    peer("nLabel", "x", { DNSName: `${"a".repeat(64)}.b.` }),
    peer("nLabels", "x", { DNSName: `${"a".repeat(63)}.b.` }),
    peer("nLong", "x", { DNSName: `${"a".repeat(60)}.`.repeat(5) }),
    peer("nNoDns", "x", { DNSName: undefined }),
    peer("nAccent", "x", { DNSName: "é.b." }),
    null,
    "text",
    ["list"],
  ]),
  "repeated IDs and names": status([
    peer("nDup", "a"),
    peer("nDup", "b"),
    peer("nSame1", "same"),
    peer("nSame2", "SAME"),
    peer("nOk", "ok"),
  ]),
  addresses: status([
    peer("n1", "v6-first", { TailscaleIPs: ["fd7a::1", "100.64.0.9", "fd7a::2", "100.64.0.10"] }),
    peer("n2", "wrong", {
      TailscaleIPs: ["100.64.0.09", "100.64.0", "100.64.0.256", " 100.64.0.1", "fd7a::1::2", 7, null],
    }),
    peer("n3", "zones", { TailscaleIPs: ["fe80::1%eth0", "fe80::1%", "::ffff:100.64.0.1", "[::1]"] }),
    peer("n4", "text", { TailscaleIPs: "100.64.0.1" }),
    peer("n5", "none", { TailscaleIPs: undefined }),
  ]),
  online: status([
    peer("n1", "off", { Online: false }),
    peer("n2", "unsaid", { Online: undefined }),
    peer("n3", "text", { Online: "true" }),
  ]),
  "no machines": status([], { Peer: null }),
  "machines as a list": status([], { Peer: [peer("n1", "one")] }),
  "not JSON": "not json",
  "cut short": status([peer("n1", "one")]).slice(0, 80),
  "a list": "[]",
  null: "null",
  "no state": "{}",
  ...Object.fromEntries(
    ["NeedsLogin", "NeedsMachineAuth", "Stopped", "Starting", "NoState", "Something", "running", 1].map((state) => [
      `state ${state}`,
      JSON.stringify({ BackendState: state }),
    ]),
  ),
};

const NETWORK = status([
  peer("nBuild1", "build-1"),
  peer("nOff1", "off", { Online: false }),
  peer("nV6only", "v6", { TailscaleIPs: ["fd7a:115c:a1e0::7"] }),
  peer("nNoIp", "noip", { TailscaleIPs: [] }),
]);

const version = (cli, daemon = `${cli}-tabc1234def-g0123abcd`, more = {}) =>
  JSON.stringify({
    majorMinorPatch: cli,
    short: cli,
    long: `${cli}-tabc1234def`,
    daemonLong: daemon ?? undefined,
    ...more,
  });
const VERSIONS = {
  vetted: version("1.104.5"),
  "the first vetted": version("1.104.4"),
  "a later patch": version("1.104.12"),
  "one patch too old": version("1.104.3"),
  "an older minor": version("1.98.9"),
  "a newer minor": version("1.106.0"),
  "a newer minor with a stamp of another shape": version("1.106.0", "1.106.0-tabc1234def-g0123abcd-x1"),
  "another major": version("2.104.4"),
  "an older daemon": version("1.104.5", "1.102.0-tdeadbeef1"),
  "a daemon without a supplement": version("1.104.5", "1.104.5-tdeadbee"),
  "no daemon": version("1.104.5", null),
  "a development daemon": version("1.104.5", "1.105.0-dev20261101-tabc1234def"),
  "an unstamped daemon": version("1.104.5", "1.104.5"),
  "a dirty daemon": version("1.104.5", "1.104.5-tabc1234def-dirty"),
  "a development CLI": version("1.104.5", undefined, { isDev: true }),
  "a CLI that says it is none": version("1.104.5", undefined, { isDev: false }),
  "a CLI whose short version differs": version("1.104.5", undefined, { short: "1.104.5-dev" }),
  "a CLI without a version": version("1.104.5", undefined, { majorMinorPatch: undefined }),
  "a CLI whose version is no text": version("1.104.5", undefined, { majorMinorPatch: 1, short: 1 }),
  "leading zeros": version("01.0104.05", "1.104.5-tdeadbee"),
  empty: "",
  "not JSON": "nope",
  "a list": "[]",
};

const client = (stdout, code = 0) => ({
  features: { env: { ORRERY_EXPERIMENTAL: "tailnet-hosts" } },
  platform: "linux",
  exists: () => true,
  run: async () => ({ kind: "exited", code, stdout }),
});

export default {
  status: {
    run: (text) => {
      const read = parseTailnetStatus(text);
      if (read.state !== "running") return read.state;
      return read.snapshot.peers.map(({ nodeId, dnsName, online, addresses }) => ({
        nodeId,
        dnsName,
        online,
        addresses,
      }));
    },
    cases: Object.entries(STATUSES).map(([name, input]) => ({ name, input })),
  },
  host: {
    run: ({ status, node, name }) =>
      tailnetHostResolver({ node, name }, client(status))().catch((refusal) => ({ refused: refusal.code })),
    cases: [
      ["its address", "nBuild1", "build-1"],
      ["renamed", "nBuild1", "old-name"],
      ["IPv6 only", "nV6only", "v6"],
      ["offline", "nOff1", "off"],
      ["without an address", "nNoIp", "noip"],
      ["gone", "nGone", "gone"],
      ["another machine under its name", "nGone", "build-1"],
    ]
      .map(([name, node, host]) => ({ name, input: { status: NETWORK, node, name: `${host}.${TAIL}` } }))
      .concat([{ name: "signed out", input: { status: '{"BackendState":"NeedsLogin"}', node: "nBuild1", name: "x" } }]),
  },
  origins: {
    run: (named) => tailnetLoginOrigins({ ORRERY_TAILNET_LOGIN_ORIGIN: named ?? undefined }),
    cases: [
      null,
      "",
      "  ",
      "https://headscale.example.org",
      " https://headscale.example.org/ ",
      "https://headscale.example.org//",
      "https://headscale.example.org:8443",
      "https://headscale.example.org:443",
      "https://headscale.example.org/path",
      "https://HEADSCALE.example.org",
      "http://headscale.example.org",
      "https://user@headscale.example.org",
      "https://user:secret@headscale.example.org",
      "headscale.example.org",
      "https://",
      "https://a.example,https://b.example",
    ].map((named) => ({ name: JSON.stringify(named), input: named })),
  },
  versions: {
    run: async (text) => {
      const { cli = null, daemon = null } = parseTailscaleVersions(text);
      const check = await checkIngressTailscale(client(text));
      return { cli, daemon, check: check.ok ? { release: check.version } : { refused: check.detail } };
    },
    cases: Object.entries(VERSIONS).map(([name, input]) => ({ name, input })),
  },
  serve: {
    run: ({ socket, capability }) => tailscaleServeArgs(socket, capability),
    cases: [
      { name: "a socket", input: { socket: "/srv/orrery/run/ingress.sock" } },
      { name: "a capability", input: { socket: "/s.sock", capability: "example.com/cap/orrery" } },
      { name: "an empty capability", input: { socket: "/s.sock", capability: "" } },
    ],
  },
  https: {
    run: ({ env, optIns }) => tailnetHttpsEnabled({ env, optIns }),
    cases: [undefined, "tailnet-hosts", "tailnet-https", "tailnet-hosts,tailnet-https"].flatMap((named) =>
      [
        {},
        { "tailnet-hosts": true },
        { "tailnet-hosts": false },
        { "tailnet-https": true },
        { "tailnet-https": false },
        { "tailnet-hosts": true, "tailnet-https": false },
        { "tailnet-hosts": false, "tailnet-https": true },
      ].map((optIns) => ({
        name: `${named ?? "nothing"} named, ${JSON.stringify(optIns)}`,
        input: { env: named ? { ORRERY_EXPERIMENTAL: named } : {}, optIns },
      })),
    ),
  },
};
