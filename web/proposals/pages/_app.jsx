import { useRouter } from 'next/router'
import '../shared/base.css'

export default function App({ Component, pageProps }) {
  const { pathname } = useRouter()
  return <Component key={pathname} {...pageProps} />
}
