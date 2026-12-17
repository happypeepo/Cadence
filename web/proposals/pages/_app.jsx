import { useRouter } from 'next/router'
import { Analytics } from '@vercel/analytics/next'
import { Host_Grotesk } from 'next/font/google'
import '../shared/base.css'

// Declared here so every page preloads it. Letters outside basic Latin come in a second file, only when a page uses them.
const font = Host_Grotesk({ subsets: ['latin'], variable: '--font', display: 'swap' })
export default function App({ Component, pageProps }) {
  const { pathname } = useRouter()
  return <div className={font.variable}><Component key={pathname} {...pageProps} />{process.env.ON_VERCEL && <Analytics />}</div>
}
