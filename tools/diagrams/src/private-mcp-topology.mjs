// docs/preparation/private-mcp-access/connection-design.md, "Preferred topology": who
// talks to whom when a conversation reaches the daemon through the tunnel and the
// authenticated MCP adapter. Dashed edges are the Mermaid source's dotted ones.

export default {
  name: "private-mcp-topology",
  width: 960,
  height: 600,
  title: "Proposed private MCP topology",
  desc:
    "Inside the OpenAI product boundary, Cal's actual conversation sends MCP requests to the OpenAI tunnel endpoint. On the approved " +
    "private ORCA host, the tunnel-client makes outbound HTTPS polling and responses to that endpoint, which passes queued requests back " +
    "over the connection the client initiated. The tunnel-client calls the authenticated MCP adapter (issue 327) over private HTTP MCP; " +
    "the adapter calls the ORCA daemon in token mode with a per-principal credential over loopback RPC; the daemon uses ORCA's stores and " +
    "authorization. The conversation and the approved OAuth authorization server exchange user linking and the token flow, and the adapter " +
    "validates issuer, audience, subject and current authority against that server.",
  draw(k) {
    const out = [];
    const N = (x, y, w, h, title, sub, o = {}) =>
      k.node({
        x,
        y,
        w,
        h,
        tone: o.tone,
        lines: [{ parts: title, size: 14 }, ...(sub ? [{ text: sub, size: 13 }] : [])],
      });
    const s = (t, weight = 500) => [{ text: t, weight }];

    // groups
    out.push(k.group({ x: 24, y: 24, w: 220, h: 280, label: "OpenAI product boundary", fill: "surface-base" }));
    out.push(k.group({ x: 400, y: 150, w: 536, h: 426, label: "Approved private ORCA host", fill: "surface-base" }));

    const C = { x: 40, y: 64, w: 188, h: 56 };
    const T = { x: 40, y: 208, w: 188, h: 56 };
    const I = { x: 700, y: 62, w: 236, h: 56 };
    const B = { x: 424, y: 208, w: 220, h: 56 };
    const M = { x: 424, y: 336, w: 220, h: 56 };
    const D = { x: 424, y: 488, w: 220, h: 56 };
    const S = { x: 716, y: 488, w: 196, h: 56 };
    const cy = (n) => n.y + n.h / 2;
    const cx = (n) => n.x + n.w / 2;

    // edges
    out.push(
      k.edge(
        [
          [cx(C), C.y + C.h],
          [cx(C), T.y],
        ],
        { label: { text: "MCP request", at: [cx(C), 170], ground: "surface-base" } },
      ),
    );
    out.push(
      k.edge(
        [
          [C.x + C.w, cy(C)],
          [I.x, cy(C)],
        ],
        { both: true },
      ),
    );
    out.push(k.edgeLabel((C.x + C.w + I.x) / 2 + 20, cy(C) - 8, "user linking and token flow"));
    // tunnel: the client polls out; queued requests come back over that connection
    out.push(
      k.edge([
        [B.x, B.y + 18],
        [T.x + T.w, T.y + 18],
      ]),
    );
    out.push(
      k.edgeLabel((T.x + T.w + B.x) / 2 - 4, T.y - 38, ["outbound HTTPS", "polling and", "responses"], {
        plate: false,
      }),
    );
    out.push(
      k.edge(
        [
          [T.x + T.w, T.y + 38],
          [B.x, B.y + 38],
        ],
        { kind: "soft" },
      ),
    );
    out.push(
      k.edgeLabel((T.x + T.w + B.x) / 2 - 4, T.y + 78, ["queued requests", "over the initiated", "connection"], {
        plate: false,
      }),
    );
    out.push(
      k.edge([
        [cx(B), B.y + B.h],
        [cx(B), M.y],
      ]),
    );
    out.push(k.edgeLabel(cx(B) + 12, 306, "private HTTP MCP", { anchor: "start", ground: "surface-base" }));
    out.push(
      k.edge([
        [cx(M), M.y + M.h],
        [cx(M), D.y],
      ]),
    );
    out.push(
      k.edgeLabel(cx(M) + 12, 436, ["per-principal credential", "over loopback RPC"], {
        anchor: "start",
        ground: "surface-base",
      }),
    );
    out.push(
      k.edge([
        [D.x + D.w, cy(D)],
        [S.x, cy(D)],
      ]),
    );
    out.push(
      k.edge(
        [
          [M.x + M.w, cy(M)],
          [cx(I), cy(M)],
          [cx(I), I.y + I.h],
        ],
        { kind: "soft" },
      ),
    );
    out.push(
      k.edgeLabel(cx(I) - 12, 236, ["validate issuer,", "audience, subject", "and current", "authority"], {
        anchor: "end",
        ground: "surface-base",
      }),
    );

    // nodes
    out.push(N(C.x, C.y, C.w, C.h, s("Cal's actual"), "conversation"));
    out.push(N(T.x, T.y, T.w, T.h, s("OpenAI tunnel"), "endpoint"));
    out.push(N(I.x, I.y, I.w, I.h, s("Approved OAuth"), "authorization server"));
    out.push(N(B.x, B.y, B.w, B.h, [{ text: "tunnel-client", font: "mono", weight: 500 }]));
    out.push(N(M.x, M.y, M.w, M.h, s("Authenticated MCP adapter"), "issue #327"));
    out.push(N(D.x, D.y, D.w, D.h, s("ORCA daemon"), "in token mode"));
    out.push(N(S.x, S.y, S.w, S.h, s("ORCA stores"), "and authorization"));
    return out.join("\n");
  },
};
