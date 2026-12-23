import { spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { createReadStream, mkdtempSync, openSync, readFileSync, statSync, writeFileSync } from "node:fs";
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
  console.log(`DIAG ${name} size=${size(file)} code=${String(code)} ms=${Date.now() - t} auth=${authed} out=${size(out)} pushed=${pushed} marks=${marks.slice(0, 12).join(" ")} so=${so.slice(0, 200)} err=${code === 0 ? "" : err.slice(-300).replace(/\r?\n/g, "|")}`);
}
it("diag", async () => {
  writeFileSync(join(dir, "recv.js"), "const fs=require('fs');const o=fs.openSync(process.argv[2],'w');let n=0;process.stdin.on('data',c=>{fs.writeSync(o,c);n+=c.length;if(n>=+process.argv[3])process.exit(0)})");
  const fwd = (p: string) => p.replaceAll("\\", "/");
  for (const mb of [1, 3, 12]) {
    const file = join(dir, `${mb}.bin`); writeFileSync(file, randomBytes(mb * MB));
    const ps = (out: string, buf: number) => windowsInvocation(`$out=New-Object IO.FileStream('${out}',[IO.FileMode]::Create,[IO.FileAccess]::Write,[IO.FileShare]::ReadWrite,1)
$left=[long]${mb * MB};$b=New-Object byte[] ${buf};$c=0
while($left -gt 0){$n=$stdin.Read($b,0,[int][Math]::Min($b.Length,$left));if($n -le 0){throw 'short'};$out.Write($b,0,$n);$out.Flush();$left-=$n;$c++}
$out.Dispose();[Console]::Out.WriteLine("reads $c")`);
    for (const [name, buf, how] of [["ps1m", MB, "pipe"], ["ps64k", 65536, "pipe"], ["ps4k", 4096, "pipe"], ["psfd", 65536, "fd"]] as const) {
      const out = join(dir, `${name}${mb}`); const { command, input } = ps(out, buf);
      await run(`${name}-${mb}`, command, input, file, out, how);
    }
    const out = join(dir, `node${mb}`);
    await run(`node-${mb}`, ["node", fwd(join(dir, "recv.js")), fwd(out), String(mb * MB)], "", file, out, "pipe");
    const out2 = join(dir, `nodefd${mb}`);
    await run(`nodefd-${mb}`, ["node", fwd(join(dir, "recv.js")), fwd(out2), String(mb * MB)], "", file, out2, "fd");
  }
}, 900_000);
