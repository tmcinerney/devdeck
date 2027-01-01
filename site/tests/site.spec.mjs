// What every size of the site must do. See "Site changes: definition of done" in CLAUDE.md.
import { fileURLToPath } from 'node:url';
import { test, expect } from '@playwright/test';
import AxeBuilder from '@axe-core/playwright';

// The smallest dashboard text allowed, in CSS pixels. The 80-column frame on a
// 375-pt iPhone SE is about 6.9px; below 6.5 it stops being legible without zooming.
const MIN_FRAME_PX = 6.5;

// Collects console errors, page errors and failed same-origin requests while the page loads.
async function open(page) {
  const problems = [];
  page.on('console', (m) => m.type() === 'error' && problems.push(`console: ${m.text()}`));
  page.on('pageerror', (e) => problems.push(`page error: ${e.message}`));
  page.on('response', (r) => r.url().startsWith('http://127.0.0.1') && r.status() >= 400 && problems.push(`${r.status()} ${r.url()}`));
  // The copy buttons are tested without touching the real clipboard.
  await page.addInitScript(() => {
    window.__copied = [];
    Object.defineProperty(navigator, 'clipboard', { value: { writeText: async (t) => window.__copied.push(t) } });
  });
  await page.goto('/');
  await page.evaluate(() => document.fonts.ready);
  return problems;
}

test('loads with no errors and no failed requests', async ({ page }) => {
  const problems = await open(page);
  await page.waitForLoadState('networkidle');
  expect(problems).toEqual([]);
});

test('the page never scrolls sideways', async ({ page }) => {
  await open(page);
  const { scroll, width } = await page.evaluate(() => ({
    scroll: document.documentElement.scrollWidth, width: document.documentElement.clientWidth,
  }));
  expect(scroll, 'page is wider than the viewport').toBeLessThanOrEqual(width);
});

test('every dashboard frame fits its box at a legible size', async ({ page }) => {
  await open(page);
  // Show every tour step at once so each frame is measured, not only the first.
  await page.evaluate(() => document.querySelectorAll('.tour .step').forEach((s) => (s.hidden = false)));
  // Measure with both weights of the frame font in place, never a fallback.
  await page.evaluate(() => Promise.all(['400', '700'].map((w) => document.fonts.load(`${w} 12px "JetBrains Mono"`))));
  // Let the page's fit-to-box step run for the frames that just appeared.
  await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
  await page.evaluate(() => {
    window.wideGlyphs = (pre) => {
      const cell = parseFloat(getComputedStyle(pre).fontSize) * 0.6;
      const odd = new Map();
      const walk = document.createTreeWalker(pre, NodeFilter.SHOW_TEXT);
      const range = document.createRange();
      for (let n = walk.nextNode(); n; n = walk.nextNode()) {
        for (let i = 0; i < n.length; i++) {
          range.setStart(n, i); range.setEnd(n, i + 1);
          const w = range.getBoundingClientRect().width;
          if (n.data[i] !== '\n' && Math.abs(w - cell) > cell * 0.02) odd.set(n.data[i], `${(w / cell).toFixed(2)} cells`);
        }
      }
      return [...odd].map(([c, w]) => `${c} U+${c.codePointAt(0).toString(16)} ${w}`).join(', ');
    };
  });
  const frames = await page.locator('pre.term').evaluateAll((els) => els
    .filter((e) => e.offsetParent !== null)
    .map((e) => ({
      label: e.closest('.step, .frame')?.innerText.split('\n')[0].slice(0, 40),
      scroll: e.scrollWidth, width: e.clientWidth,
      font: parseFloat(getComputedStyle(e).fontSize),
      boxRight: e.getBoundingClientRect().right, viewport: document.documentElement.clientWidth,
      // Characters drawn wider than one cell: a glyph that fell back to another font.
      wide: e.scrollWidth > e.clientWidth + 1 ? wideGlyphs(e) : '',
    })));
  expect(frames.length).toBeGreaterThanOrEqual(7);
  for (const f of frames) {
    expect.soft(f.scroll, `frame "${f.label}" scrolls inside its box at ${f.font}px; wide glyphs: ${f.wide || 'none'}`).toBeLessThanOrEqual(f.width + 1);
    expect.soft(f.font, `frame "${f.label}" text is ${f.font}px`).toBeGreaterThanOrEqual(MIN_FRAME_PX);
    expect.soft(f.boxRight, `frame "${f.label}" runs off the screen`).toBeLessThanOrEqual(f.viewport + 1);
  }
});

test('the tour steps by click, by arrow keys, and wraps around', async ({ page }) => {
  await open(page);
  const count = page.locator('#count');
  const visible = page.locator('.tour .step:not([hidden])');
  await expect(count).toHaveText('1 / 6');
  await page.getByRole('button', { name: 'Next' }).click();
  await expect(count).toHaveText('2 / 6');
  await expect(visible).toHaveCount(1);
  await expect(page.locator('.tour .say')).toContainText('A');
  await page.getByRole('button', { name: 'Previous' }).click();
  await page.getByRole('button', { name: 'Previous' }).click();
  await expect(count).toHaveText('6 / 6');
  // Keyboard only: focus a control, then the arrow keys move the tour.
  await page.getByRole('button', { name: 'Next' }).focus();
  await page.keyboard.press('ArrowRight');
  await expect(count).toHaveText('1 / 6');
  await page.keyboard.press('ArrowRight');
  await expect(count).toHaveText('2 / 6');
  await page.keyboard.press('ArrowLeft');
  await expect(count).toHaveText('1 / 6');
  // Tap targets stay at least 44 px.
  const box = await page.getByRole('button', { name: 'Next' }).boundingBox();
  expect(Math.min(box.width, box.height)).toBeGreaterThanOrEqual(44);
});

test('copy buttons copy their command', async ({ page }) => {
  await open(page);
  const button = page.locator('.cmd .copy').first();
  await button.click();
  await expect(button).toHaveText('Copied');
  expect(await page.evaluate(() => window.__copied)).toEqual(['nix run github:tmcinerney/devdeck -- demo']);
});

for (const colorScheme of ['light', 'dark']) {
  test(`has no serious accessibility problems (${colorScheme})`, async ({ page }) => {
    await page.emulateMedia({ colorScheme });
    await open(page);
    const { violations } = await new AxeBuilder({ page }).withTags(['wcag2a', 'wcag2aa', 'wcag21aa', 'best-practice']).analyze();
    const serious = violations.filter((v) => ['serious', 'critical'].includes(v.impact));
    expect(serious.map((v) => `${v.id}: ${v.help} (${v.nodes.map((n) => n.target).join(', ')})`)).toEqual([]);
  });
}

test('links go somewhere', async ({ page, request }, info) => {
  await open(page);
  const release = page.locator('#changes h3').getByRole('link');
  await expect(release).toBeVisible();
  await expect(release).toHaveAttribute('href', `https://github.com/tmcinerney/devdeck/releases/tag/v${await release.textContent()}`);

  // The release link is checked at every size; check the other links once per engine.
  if (!info.project.name.endsWith('desktop-1280')) return;
  const hrefs = await page.locator('a[href]').evaluateAll((as) => as.map((a) => a.getAttribute('href')));
  for (const href of new Set(hrefs)) {
    if (href === '#') continue; // top of the page
    if (href.startsWith('#')) {
      expect.soft(await page.locator(`[id="${href.slice(1)}"]`).count(), `no target for ${href}`).toBe(1);
    } else if (href.startsWith('/') || !/^[a-z]+:/.test(href)) {
      expect.soft((await request.get(href)).status(), `${href} is missing`).toBe(200);
    } else {
      // Outside links aren't fetched (tests stay off the network); they must at least be https.
      expect.soft(href, 'outside links use https').toMatch(/^https:\/\//);
    }
  }
  for (const file of ['/llms.txt', '/robots.txt', '/sitemap.xml', '/og.png']) {
    expect.soft((await request.get(file)).status(), `${file} is missing`).toBe(200);
  }
});

// Pixel snapshots run where SITE_VISUAL=1 (CI, on Linux, where they were recorded).
// Mask release text and keep the masked list one line tall in the screenshot only.
test('looks the same as the reviewed snapshot', async ({ page }) => {
  test.skip(!process.env.SITE_VISUAL, 'set SITE_VISUAL=1 to compare pixels');
  await open(page);
  const mask = [page.locator('.req'), page.locator('footer'), page.locator('#changes ul, #changes h3')];
  const stylePath = fileURLToPath(new URL('snapshot.css', import.meta.url));
  await expect(page).toHaveScreenshot('page.png', { fullPage: true, mask, stylePath });
});
