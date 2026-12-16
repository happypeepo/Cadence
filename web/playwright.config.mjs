import { defineConfig } from '@playwright/test'
const port = process.env.PORT || 4821
export default defineConfig({
  testDir: 'tests',
  testMatch: '*.spec.mjs',
  timeout: 60000,
  use: { baseURL: 'http://localhost:' + port },
  webServer: {
    command: `python3 -m http.server ${port} --bind 127.0.0.1 --directory out`,
    url: 'http://localhost:' + port,
    reuseExistingServer: true,
  },
  projects: ['chromium', 'webkit', 'firefox'].map((browserName) => ({
    name: browserName,
    // The full Chromium build has WebGPU when headless. The default headless shell does not.
    use: { browserName, ...(browserName === 'chromium' && { channel: 'chromium' }) },
  })),
})
