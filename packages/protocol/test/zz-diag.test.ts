import { spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { createReadStream, existsSync, mkdtempSync, openSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { it } from "vitest";
import { windowsInvocation } from "../src/windows-remote.js";
const live = JSON.parse(process.env.ORRERY_SSH_TUNNEL_TEST!) as { destination: string; sshPort: number; identity: string };
const dir = mkdtempSync(join(tmpdir(), "diag-"));
const args = ["-F", "none", "-v", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=NUL", "-i", live.identity, "-p", String(live.sshPort), live.destination];
const MB = 1 << 20;
const size = (p: string) => { try { return statSync(p).size; } catch { return -1; } };
async function run(name: string, words: string[], head: string, file: string, out: string, how: "pipe" | "fd", ms = 25_000) {
  const t = Date.now();
  let input = file;
  if (how === "fd") { input = join(dir, `${name}.in`); writeFileSync(input, Buffer.concat([Buffer.from(head), readFileSync(file)])); }
  const child = spawn("ssh", [...args, ...words], { stdio: [how === "fd" ? openSync(input, "r") : "pipe", "pipe", "pipe"], windowsHide: true });
  let err = "", so = ""; let authed = 0;
  child.stderr!.on("data", (d) => { err += d; if (!authed && err.includes("Entering interactive")) authed = Date.now() - t; });
  child.stdout!.on("data", (d) => (so += d));
  let pushed = 0;
  if (how === "pipe") { child.stdin!.on("error", () => {}); child.stdin!.write(head); createReadStream(file, { highWaterMark: MB }).on("data", (c) => (pushed += c.length)).pipe(child.stdin!); }
  const marks: string[] = [];
  const iv = setInterval(() => marks.push(`${((Date.now() - t) / 1000).toFixed(0)}s:${size(out)}`), 2000);
  const code = await new Promise((r) => { const k = setTimeout(() => { r("TIMEOUT"); child.kill(); }, ms); child.once("exit", (c) => { clearTimeout(k); r(c); }); });
  clearInterval(iv);
  console.log(`DIAG ${name} size=${size(file)} code=${String(code)} ms=${Date.now() - t} auth=${authed} out=${size(out)} pushed=${pushed} marks=${marks.slice(0, 12).join(" ")} so=${so.slice(0, 200)} err=${code === 0 ? "" : err.slice(-900).replace(/\r?\n/g, "|")}`);
}
it("diag", async () => {
  const fwd = (p: string) => p.replaceAll("\\", "/");
  const enc = (length: number, open: string) => {
    const text = `$ErrorActionPreference='Stop';${open};$b=New-Object byte[] ${length};$n=0;while($n -lt ${length}){$r=$stdin.Read($b,$n,${length}-$n);if($r -lt 1){exit 9};$n+=$r};& ([scriptblock]::Create([Text.Encoding]::UTF8.GetString($b)))`;
    console.log(`DIAG chars ${text.length}`);
    return Buffer.from(text.padEnd(Math.ceil(text.length / 3) * 3), "utf16le").toString("base64");
  };
  const plain = "$stdin=[Console]::OpenStandardInput()";
  const handle = "$s=[Console]::OpenStandardInput();$h=$s.GetType().GetField('_handle','NonPublic,Instance').GetValue($s)";
  const opens = {
    plainNoInput: [plain, ["-InputFormat", "None"]],
    fsAsync: [`${handle};$stdin=New-Object IO.FileStream($h,'Read',4096,$true)`, []],
    fsAsyncNoInput: [`${handle};$stdin=New-Object IO.FileStream($h,'Read',4096,$true)`, ["-InputFormat", "None"]],
    fsSync: [`${handle};$stdin=New-Object IO.FileStream($h,'Read',4096,$false)`, []],
  } as const;
  for (const mb of [3, 40]) {
    const file = join(dir, `${mb}.bin`); writeFileSync(file, randomBytes(mb * MB));
    for (const again of [1, 2, 3])
      for (const [name, [open, extra]] of Object.entries(opens)) {
        const out = join(dir, `${name}${mb}-${again}`);
        const program = `$ProgressPreference='SilentlyContinue'
$out=New-Object IO.FileStream('${out}',[IO.FileMode]::Create,[IO.FileAccess]::Write,[IO.FileShare]::ReadWrite)
$left=[long]${mb * MB};$b=New-Object byte[] 1048576;$c=0
while($left -gt 0){$n=$stdin.Read($b,0,[int][Math]::Min($b.Length,$left));if($n -le 0){throw 'short'};$out.Write($b,0,$n);$left-=$n;$c++}
$out.Dispose();[Console]::Out.WriteLine("reads $c")`;
        await run(`${name}-${mb}-${again}`, ["powershell", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", ...extra, "-EncodedCommand", enc(Buffer.byteLength(program), open)], program, file, out, "pipe", mb === 3 ? 8000 : 15_000);
        if (existsSync(out)) console.log(`DIAG same=${readFileSync(out).equals(readFileSync(file))}`);
      }
  }
}, 900_000);
