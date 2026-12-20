// Site tests: layout, interaction, accessibility and look at phone, tablet and
// desktop sizes, in Chromium and WebKit (the engine behind every iPhone browser).
// Run from site/ after `node scripts/build-site.mjs`: `npx playwright test`.
import { defineConfig, devices } from '@playwright/test';

// Each device runs in the engine it really ships: every iPhone and iPad browser is
// WebKit, Android and desktop Chrome are Chromium. Desktops run in both.
const desktop = (width, height) => ({ viewport: { width, height } });
const targets = [
  ['webkit', 'iphone-se', devices['iPhone SE (3rd gen)']],
  ['webkit', 'iphone-se-landscape', devices['iPhone SE (3rd gen) landscape']],
  ['webkit', 'iphone-15', devices['iPhone 15']],
  ['webkit', 'iphone-15-landscape', devices['iPhone 15 landscape']],
  ['webkit', 'ipad', devices['iPad (gen 11)']],
  ['webkit', 'ipad-landscape', devices['iPad (gen 11) landscape']],
  ['chromium', 'pixel-7', devices['Pixel 7']],
  ['chromium', 'pixel-7-landscape', devices['Pixel 7 landscape']],
  ['chromium', 'galaxy-tab-landscape', devices['Galaxy Tab S4 landscape']],
  ['chromium', 'desktop-1280', desktop(1280, 800)],
  ['chromium', 'desktop-1920', desktop(1920, 1080)],
  ['webkit', 'desktop-1280', desktop(1280, 800)],
  ['webkit', 'desktop-1920', desktop(1920, 1080)],
];

// WebKit runs where it is installed (CI); SITE_BROWSERS=chromium skips it locally.
const browsers = (process.env.SITE_BROWSERS || 'chromium,webkit').split(',');

export default defineConfig({
  testDir: 'tests',
  outputDir: 'test-results',
  snapshotPathTemplate: '{testDir}/__screenshots__/{projectName}/{arg}{ext}',
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  retries: process.env.CI ? 1 : 0,
  reporter: process.env.CI ? [['github'], ['dot'], ['html', { open: 'never' }]] : 'list',
  expect: { toHaveScreenshot: { maxDiffPixelRatio: 0.002, animations: 'disabled' } },
  use: { baseURL: 'http://127.0.0.1:4173' },
  webServer: { command: 'node tests/serve.mjs', url: 'http://127.0.0.1:4173', reuseExistingServer: !process.env.CI },
  projects: targets
    .filter(([browserName]) => browsers.includes(browserName))
    .map(([browserName, size, device]) => ({ name: `${browserName}-${size}`, use: { ...device, browserName } })),
});
