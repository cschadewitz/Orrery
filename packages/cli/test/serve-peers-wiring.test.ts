// `orrery serve`'s peer wiring helpers (#1855): the stdio shim reaches the daemon on loopback only.
import { describe, expect, it } from "vitest";
import { loopbackEndpoint } from "../src/commands/index.js";

describe("loopbackEndpoint", () => {
  it("names loopback for a loopback or wildcard listener, and nothing for one bound elsewhere", () => {
    expect(loopbackEndpoint("127.0.0.1", 6722)).toBe("http://127.0.0.1:6722");
    expect(loopbackEndpoint("0.0.0.0", 1)).toBe("http://127.0.0.1:1");
    expect(loopbackEndpoint("localhost", 2)).toBe("http://127.0.0.1:2");
    expect(loopbackEndpoint("::1", 3)).toBe("http://[::1]:3");
    expect(loopbackEndpoint("[::]", 4)).toBe("http://[::1]:4");
    expect(loopbackEndpoint("100.64.0.7", 5)).toBeUndefined();
    expect(loopbackEndpoint("192.0.2.10", 6)).toBeUndefined();
  });
});
