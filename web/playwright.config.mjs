import { defineConfig } from '@playwright/test'
export default defineConfig({
  testDir: 'tests',
  testMatch: '*.spec.mjs',
  timeout: 60000,
  use: { baseURL: 'http://localhost:4821' },
  webServer: {
    command: 'python3 -m http.server 4821 --bind 127.0.0.1 --directory out',
    url: 'http://localhost:4821',
    reuseExistingServer: true,
  },
  projects: ['chromium', 'webkit', 'firefox'].map((browserName) => ({
    name: browserName,
    use: { browserName },
  })),
})
