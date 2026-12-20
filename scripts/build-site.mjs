// Build the website: site/index.html -> site/dist/.
// - Every <pre class="term" data-size="WxH" data-keys="..."> is filled with a frame from
//   `devdeck snapshot --demo --html`: the real renderer over made-up stacks, as text, so
//   the pictures change when the UI does. data-narrow="WxH" adds a second frame at that
//   size for phones.
// - <!-- changelog --> becomes the latest release's highlights from CHANGELOG.md.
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

// The latest release from Release Please's CHANGELOG.md: its headline features
// (at most 5) and any breaking changes, then a count of the fixes. The full list
// stays on GitHub.
function changelog() {
  const latest = fs.readFileSync('CHANGELOG.md', 'utf8').split(/^## /m)[1];
  if (!latest) throw new Error('CHANGELOG.md has no release');
  const [head, ...rest] = latest.split('\n');
  // `[0.4.0](compare-url) (date)`, or `0.1.0 (date)` for a first release.
  const m = head.match(/^\[(.+?)\]\((.+?)\) \((.+?)\)/) || head.match(/^(\S+)() \((.+?)\)/);
  if (!m) throw new Error(`CHANGELOG.md: can't read the release heading "${head}"`);
  const [, ver, url, date] = m;
  const groups = {};
  let group = '';
  for (const line of rest) {
    const h = line.match(/^### (.+)/);
    if (h) group = h[1];
    const item = line.match(/^\* (.+)/);
    // Site-only entries (scope `site`) aren't changes to devdeck itself.
    if (item && group && !item[1].startsWith('**site:**')) (groups[group] ||= []).push(item[1]
      .replace(/ \(\[[0-9a-f]{7}\]\([^)]*\)\)/g, '').replace(/ \(\[#(\d+)\]\([^)]*\)\)/g, '').replace(/\*\*(.+?):\*\*/, '$1:'));
  }
  const pick = (re) => Object.keys(groups).filter((g) => re.test(g)).flatMap((g) => groups[g]);
  const items = [...pick(/BREAKING/).map((t) => 'Breaking: ' + t), ...pick(/Features/).slice(0, 5)];
  const fixes = pick(/Bug fixes|Performance/).length;
  const more = Math.max(0, pick(/Features/).length - 5);
  const tail = [more && `${more} more feature${more > 1 ? 's' : ''}`, fixes && `${fixes} fix${fixes > 1 ? 'es' : ''}`].filter(Boolean);
  if (tail.length) items.push(`Plus ${tail.join(' and ')}.`);
  const release = `https://github.com/tmcinerney/devdeck/releases/tag/v${ver}`;
  return `<h3><a href="${escape(release)}">${escape(ver)}</a><small>${escape(date)}</small></h3>`
    + `<ul>${items.map((t) => `<li>${escape(t).replace(/`([^`]+)`/g, "<code>$1</code>")}</li>`).join('') || '<li>Maintenance only.</li>'}</ul>`;
}

let html = fs.readFileSync('site/index.html', 'utf8');
if (!html.includes('<!-- changelog -->')) throw new Error('site/index.html has no <!-- changelog --> marker');
// Replacement functions, not strings: `$'` or `$&` in a changelog entry must stay literal.
html = html.replaceAll('{{version}}', () => version).replace('<!-- changelog -->', () => changelog());
let frames = 0;
html = html.replace(/<pre class="term"([^>]*)><\/pre>/g, (whole, attrs) => {
  const get = (name) => attrs.match(new RegExp(`data-${name}="([^"]*)"`))?.[1];
  if (!get('size')) throw new Error(`frame without data-size: ${whole}`);
  const keys = unescape(get('keys') ?? '').replace(/\\n/g, '\n');
  // Screen readers get the label, not hundreds of box-drawing characters.
  const label = get('label');
  const a11y = ` role="img" aria-label="${label || 'The devdeck dashboard over made-up stacks; the caption below describes it.'}"`;
  frames++;
  let out = `<pre class="term w"${a11y}>${frame(get('size'), keys)}</pre>`;
  if (get('narrow')) out += `<pre class="term n"${a11y}>${frame(get('narrow'), keys)}</pre>`;
  return out;
});
// A frame the regex missed (reordered attributes, a stray >) must fail the build, not ship empty.
if (!frames || /<pre class="term"/.test(html) || /<pre class="term [wn]"[^>]*><\/pre>/.test(html)) throw new Error('a terminal frame was not filled');
if (inline) html = html.replace(/<link rel="preload"[^>]*>\n/g, '');
if (inline) html = html.replace(/url\((fonts\/[^)]+\.woff2)\)/g, (_, f) => `url(data:font/woff2;base64,${fs.readFileSync(`site/${f}`).toString('base64')})`);

fs.rmSync('site/dist', { recursive: true, force: true });
fs.mkdirSync('site/dist');
fs.writeFileSync('site/dist/index.html', html);
for (const f of fs.readdirSync('site')) if (f !== 'index.html' && f !== 'dist') fs.cpSync(`site/${f}`, `site/dist/${f}`, { recursive: true });
fs.copyFileSync('docs/hero.png', 'site/dist/og.png');
// llms.txt: what an agent needs to install devdeck, then the same SKILL.md `devdeck skill` prints.
const skill = execFileSync(bin, ['skill'], { encoding: 'utf8' }).replace(/^---\n[\s\S]*?\n---\n/, '');
fs.writeFileSync('site/dist/llms.txt', `# devdeck

> A terminal dashboard and CLI for every running devenv (https://devenv.sh) stack on a machine. Version ${version}. macOS and Linux. MIT.

Requires devenv 2.4+ with \`process.manager.implementation = "native";\` in each project's devenv.nix.

## Install

- Homebrew: \`brew install tmcinerney/tap/devdeck\`
- Nix: \`nix profile add github:tmcinerney/devdeck\` (or \`nix run github:tmcinerney/devdeck -- demo\` to try the dashboard over made-up stacks)
- Binaries: https://github.com/tmcinerney/devdeck/releases
- Agent setup: \`devdeck skill --install ~/.claude/skills\` (a stub that runs \`devdeck skill\`), or \`claude mcp add devdeck -- devdeck mcp\`

## Links

- Source and README: https://github.com/tmcinerney/devdeck
- Changelog: https://github.com/tmcinerney/devdeck/blob/main/CHANGELOG.md

## Usage (output of \`devdeck skill\`)
${skill}`);
console.log(`site/dist (devdeck ${version})`);
