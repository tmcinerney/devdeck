// Build the website: site/index.html -> site/dist/index.html.
// Every <pre class="term" data-size="WxH" data-keys="..."> is filled with a frame from
// `devdeck snapshot --demo --html`, so the pictures are the real renderer over made-up
// stacks, as text, and change when the UI does. Usage: node scripts/build-site.mjs [BIN]
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';

// --inline embeds the fonts as data URIs, for a single-file preview.
const inline = process.argv.includes('--inline');
const bin = process.argv.slice(2).find((a) => !a.startsWith('--')) || 'target/debug/devdeck';
const version = fs.readFileSync('Cargo.toml', 'utf8').match(/^version = "(.+)"/m)[1];
const unescape = (s) => s.replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&amp;/g, '&');

let html = fs.readFileSync('site/index.html', 'utf8').replaceAll('{{version}}', version);
html = html.replace(/<pre class="term"([^>]*)><\/pre>/g, (whole, attrs) => {
  const size = attrs.match(/data-size="([^"]+)"/)[1];
  const keys = unescape(attrs.match(/data-keys="([^"]*)"/)?.[1] ?? '').replace(/\\n/g, '\n');
  const args = ['snapshot', size, '--demo', '--html'];
  if (keys) args.push('--keys', keys);
  const frame = execFileSync(bin, args, { encoding: 'utf8' }).replace(/\n$/, '');
  return `<pre class="term"${attrs}>${frame}</pre>`;
});

if (inline) html = html.replace(/url\((fonts\/[^)]+\.woff2)\)/g, (_, f) => `url(data:font/woff2;base64,${fs.readFileSync(`site/${f}`).toString('base64')})`);

fs.rmSync('site/dist', { recursive: true, force: true });
fs.mkdirSync('site/dist');
fs.writeFileSync('site/dist/index.html', html);
for (const f of fs.readdirSync('site')) if (f !== 'index.html' && f !== 'dist') fs.cpSync(`site/${f}`, `site/dist/${f}`, { recursive: true });
console.log(`site/dist/index.html (devdeck ${version})`);
