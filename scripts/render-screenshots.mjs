// Render HTML fragments to PNGs through headless Chrome's DevTools protocol (no packages).
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
const chrome = process.env.CHROME || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
const port = 9333;
const proc = spawn(chrome, ['--headless=new', `--remote-debugging-port=${port}`, '--user-data-dir=' + path.join(os.tmpdir(), 'devdeck-shots-chrome'), 'about:blank'], { stdio: 'ignore' });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let targets;
for (let i = 0; i < 50; i++) { try { targets = await (await fetch(`http://127.0.0.1:${port}/json`)).json(); break; } catch { await sleep(200); } }
const tab = targets.find((t) => t.type === 'page');
const ws = new WebSocket(tab.webSocketDebuggerUrl);
await new Promise((r) => ws.addEventListener('open', r));
let id = 0; const waiting = new Map();
ws.addEventListener('message', (e) => { const m = JSON.parse(e.data); if (waiting.has(m.id)) { waiting.get(m.id)(m.result); waiting.delete(m.id); } });
const send = (method, params = {}) => new Promise((r) => { const n = ++id; waiting.set(n, r); ws.send(JSON.stringify({ id: n, method, params })); });
await send('Emulation.setDeviceMetricsOverride', { width: 1600, height: 1000, deviceScaleFactor: 2, mobile: false });
await send('Emulation.setDefaultBackgroundColorOverride', { color: { r: 0, g: 0, b: 0, a: 0 } });
const args = process.argv.slice(2);
for (let i = 0; i < args.length; i += 2) {
  const body = fs.readFileSync(args[i], 'utf8');
  const html = `<html><body style="margin:0;background:transparent">
<div id="shot" style="display:inline-block;padding:44px;background:linear-gradient(135deg,#45475a,#1e1e2e 55%,#11111b)">
 <div style="border-radius:12px;overflow:hidden;box-shadow:0 24px 64px rgba(0,0,0,.6);border:1px solid #45475a">
  <div style="background:#181825;height:34px;display:flex;align-items:center;gap:8px;padding:0 14px;position:relative">
   <span style="width:12px;height:12px;border-radius:50%;background:#f38ba8"></span>
   <span style="width:12px;height:12px;border-radius:50%;background:#f9e2af"></span>
   <span style="width:12px;height:12px;border-radius:50%;background:#a6e3a1"></span>
   <span style="position:absolute;left:0;right:0;text-align:center;color:#7f849c;font:13px -apple-system,sans-serif">devdeck</span>
  </div>
  <pre style="margin:0;padding:14px 16px;background:#1e1e2e;color:#cdd6f4;font:13px/1.3 'JetBrains Mono','SF Mono',Menlo,monospace">${body}</pre>
 </div></div></body></html>`;
  const page = path.join(os.tmpdir(), 'devdeck-shot.html');
  fs.writeFileSync(page, html);
  await send('Page.navigate', { url: 'file://' + page });
  await sleep(800);
  const r = await send('Runtime.evaluate', { expression: 'JSON.stringify(document.getElementById("shot").getBoundingClientRect())', returnByValue: true });
  const b = JSON.parse(r.result.value);
  const shot = await send('Page.captureScreenshot', { format: 'png', clip: { x: b.x, y: b.y, width: b.width, height: b.height, scale: 1 } });
  fs.writeFileSync(args[i + 1], Buffer.from(shot.data, 'base64'));
  console.log(args[i + 1], Math.round(b.width), Math.round(b.height));
}
ws.close(); proc.kill();
