/** The device `assertFenceVolume` asks diskutil about on macOS (#2516): it refuses a plain folder. */
import { describe, expect, it } from "vitest";
import { fenceDevice } from "../src/first-run-fence.js";

const HEADER = "Filesystem   512-blocks      Used Available Capacity  Mounted on\n";

describe("fenceDevice", () => {
  it.each([
    ["/dev/disk3s5   965595304 512000000 400000000    57%    /System/Volumes/Data\n", "/dev/disk3s5"],
    ["/dev/disk3s1s1 965595304  20000000 400000000     5%    /\n", "/dev/disk3s1s1"],
    ["/dev/disk5     965595304  20000000 400000000     5%    /Volumes/A disk\n", "/dev/disk5"],
  ])("reads the folder's device from df", (line, device) => {
    expect(fenceDevice(HEADER + line)).toBe(device);
  });

  it.each([
    "//person@server/share 965595304 1 2 1% /Volumes/share\n",
    "map auto_home 0 0 0 100% /System/Volumes/Data/home\n",
    "server:/dev/disk3s5 965595304 1 2 1% /Volumes/share\n",
    "",
  ])("refuses what is not a local disk: %j", (line) => {
    expect(() => fenceDevice(HEADER + line)).toThrow("volume unavailable");
  });
});
