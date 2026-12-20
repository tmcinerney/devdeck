// Site tests: layout, interaction, accessibility and look at phone, tablet and
// desktop sizes, in Chromium and WebKit (the engine behind every iPhone browser).
// Run from site/ after `node scripts/build-site.mjs`: `npx playwright test`.
import { defineConfig, devices } from '@playwright/test';

const sizes = {
  'iphone-se': devices['iPhone SE (3rd gen)'],
  'iphone-se-landscape': devices['iPhone SE (3rd gen) landscape'],
  'iphone-15': devices['iPhone 15'],
  'iphone-15-landscape': devices['iPhone 15 landscape'],
  ipad: devices['iPad (gen 11)'],
  'ipad-landscape': devices['iPad (gen 11) landscape'],
  'desktop-1280': { viewport: { width: 1280, height: 800 } },
  'desktop-1920': { viewport: { width: 1920, height: 1080 } },
};

// WebKit runs where it is installed (CI); SITE_BROWSERS=chromium skips it locally.
const browsers = (process.env.SITE_BROWSERS || 'chromium,webkit').split(',');

export default defineConfig({
  testDir: 'tests',
  outputDir: 'test-results',
  snapshotPathTemplate: '{testDir}/__screenshots__/{projectName}/{arg}{ext}',
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  retries: process.env.CI ? 1 : 0,
  reporter: process.env.CI ? [['list'], ['html', { open: 'never' }]] : 'list',
  expect: { toHaveScreenshot: { maxDiffPixelRatio: 0.002, animations: 'disabled' } },
  use: { baseURL: 'http://127.0.0.1:4173' },
  webServer: { command: 'node tests/serve.mjs', url: 'http://127.0.0.1:4173', reuseExistingServer: !process.env.CI },
  projects: browsers.flatMap((browserName) =>
    Object.entries(sizes).map(([size, device]) => ({
      name: `${browserName}-${size}`,
      use: { ...device, browserName },
    }))),
});
