import { Html, Head, Main, NextScript } from 'next/document'
export default function Document() {
  return (
    <Html lang="en">
      <Head>
        <link rel="icon" href="/icon.png" />
      </Head>
      <body>
        <script
          dangerouslySetInnerHTML={{
            __html: "try{document.documentElement.dataset.theme=localStorage.theme||'dark'}catch{}",
          }}
        />
        <Main />
        <NextScript />
      </body>
    </Html>
  )
}
