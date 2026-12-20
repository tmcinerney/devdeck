// Build the website: site/index.html -> site/dist/.
// - Every <pre class="term" data-size="WxH" data-keys="..."> is filled with a frame from
//   `devdeck snapshot --demo --html`: the real renderer over made-up stacks, as text, so
//   the pictures change when the UI does. data-narrow="WxH" adds a second frame at that
//   size for phones.
// - <!-- changelog --> becomes the newest releases from CHANGELOG.md.
// Usage: node scripts/build-site.mjs [--inline] [BIN]
//   --inline embeds the fonts as data URIs, for a single-file preview.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';

const inline = process.argv.includes('--inline');
const bin = process.argv.slice(2).find((a) => !a.startsWith('--')) || 'target/debug/devdeck';
const version = fs.readFileSync('Cargo.toml', 'utf8').match(/^version = "(.+)"/m)[1];
const unescape = (s) => s.replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&amp;/g, '&');
const escape = (s) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');

const frame = (size, keys) => {
  const args = ['snapshot', size, '--demo', '--html'];
  if (keys) args.push('--keys', keys);
  return execFileSync(bin, args, { encoding: 'utf8' }).replace(/\n$/, '');
};

// The newest releases from Release Please's CHANGELOG.md, without commit links.
function changelog(count = 3) {
  const releases = fs.readFileSync('CHANGELOG.md', 'utf8').split(/^## /m).slice(1, count + 1);
  return '<ol>' + releases.map((r) => {
    const [head, ...rest] = r.split('\n');
    const [, ver, url, date] = head.match(/\[(.+?)\]\((.+?)\) \((.+?)\)/);
    const items = [];
    let group = '';
    for (const line of rest) {
      const h = line.match(/^### (.+)/);
      if (h) group = h[1];
      const m = line.match(/^\* (.+)/);
      if (m && /Features|Bug fixes/.test(group)) {
        const text = m[1].replace(/ \(\[[0-9a-f]{7}\]\([^)]*\)\)/g, '').replace(/ \(\[#(\d+)\]\([^)]*\)\)/g, '').replace(/\*\*(.+?):\*\*/, '$1:');
        items.push(`<li>${escape(text)}</li>`);
      }
    }
    return `<li><h3><a href="${url}">${ver}</a><small>${date}</small></h3><ul>${items.join('') || '<li>Maintenance only.</li>'}</ul></li>`;
  }).join('') + '</ol>';
}

let html = fs.readFileSync('site/index.html', 'utf8').replaceAll('{{version}}', version).replace('<!-- changelog -->', changelog());
html = html.replace(/<pre class="term"([^>]*)><\/pre>/g, (whole, attrs) => {
  const get = (name) => attrs.match(new RegExp(`data-${name}="([^"]*)"`))?.[1];
  const keys = unescape(get('keys') ?? '').replace(/\\n/g, '\n');
  let out = `<pre class="term w">${frame(get('size'), keys)}</pre>`;
  if (get('narrow')) out += `<pre class="term n">${frame(get('narrow'), keys)}</pre>`;
  return out;
});
if (inline) html = html.replace(/url\((fonts\/[^)]+\.woff2)\)/g, (_, f) => `url(data:font/woff2;base64,${fs.readFileSync(`site/${f}`).toString('base64')})`);

fs.rmSync('site/dist', { recursive: true, force: true });
fs.mkdirSync('site/dist');
fs.writeFileSync('site/dist/index.html', html);
for (const f of fs.readdirSync('site')) if (f !== 'index.html' && f !== 'dist') fs.cpSync(`site/${f}`, `site/dist/${f}`, { recursive: true });
fs.copyFileSync('docs/hero.png', 'site/dist/og.png');
console.log(`site/dist (devdeck ${version})`);
