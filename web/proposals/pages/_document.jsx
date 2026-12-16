import { Html, Head, Main, NextScript } from 'next/document'
const motion = `var m;try{m=localStorage.getItem('motion')}catch(e){}document.documentElement.dataset.motion=m||(matchMedia('(prefers-reduced-motion: reduce)').matches?'off':'on')`
export default function Document() {
  return (
    <Html lang="en">
      <Head><link rel="icon" href="/favicon.png" sizes="180x180" /><link rel="icon" href="/favicon.svg" type="image/svg+xml" /><link rel="apple-touch-icon" href="/favicon.png" /><script dangerouslySetInnerHTML={{ __html: motion }} /></Head>
      <body><Main /><NextScript /></body>
    </Html>
  )
}
