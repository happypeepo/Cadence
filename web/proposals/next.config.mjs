import { dirname } from 'node:path'
import { fileURLToPath } from 'node:url'
// A separate site, so the production one never sees these pages. It shares web/ for node_modules, data and the engine.
export default {
  env: { NEXT_PUBLIC_SITE_URL: process.env.NEXT_PUBLIC_SITE_URL || 'https://heycadence.xyz', ON_VERCEL: process.env.VERCEL || '' },
  agentRules: false,
  experimental: { agentUpgrade: false },
  output: 'export',
  trailingSlash: true,
  devIndicators: false,
  turbopack: { root: dirname(dirname(fileURLToPath(import.meta.url))) },
}
