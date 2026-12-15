const domain = process.env.VERCEL_PROJECT_PRODUCTION_URL || process.env.VERCEL_URL
const configured = process.env.NEXT_PUBLIC_SITE_URL || (domain ? 'https://' + domain : '')
const url = configured
  ? new URL(configured).origin
  : process.env.NODE_ENV === 'development'
    ? ''
    : 'http://localhost:4821'
export default {
  env: { NEXT_PUBLIC_SITE_URL: url },
  agentRules: false,
  experimental: { agentUpgrade: false },
  output: 'export',
  trailingSlash: true,
  devIndicators: false,
  turbopack: { root: process.cwd() },
}
