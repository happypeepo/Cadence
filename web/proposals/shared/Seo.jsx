import Head from 'next/head'
import { facts, repo } from './facts'
import { faq } from './faq'
import { pages } from './pages.mjs'

const site = process.env.NEXT_PUBLIC_SITE_URL
export default function Seo({ path }) {
  const [title, about] = pages[path], url = site + path, image = site + '/preview.jpg', home = path === '/'
  const graph = [
    { '@type': 'WebSite', '@id': site + '/#site', name: 'Cadence', url: site + '/', inLanguage: 'en' },
    { '@type': 'WebPage', '@id': url + '#page', url, name: title, description: about, inLanguage: 'en', primaryImageOfPage: image, isPartOf: { '@id': site + '/#site' }, about: { '@id': site + '/#app' } },
    {
      '@type': 'SoftwareApplication', '@id': site + '/#app', name: 'Cadence', url: site + '/', image, description: pages['/'][1],
      applicationCategory: 'UtilitiesApplication', operatingSystem: 'macOS 13 or later (Apple silicon), Windows (64-bit), Linux (64-bit)',
      softwareVersion: facts.version.replace(/^v/, ''), downloadUrl: site + '/#download', license: repo + '/blob/main/LICENSE', sameAs: repo,
      featureList: ['Offline speech recognition', 'Dictation in 14 languages', '“Hey Cadence” voice start', 'Your own spellings and snippets'],
      offers: { '@type': 'Offer', price: '0', priceCurrency: 'USD', description: 'Free for personal and other noncommercial use' },
    },
    home
      ? { '@type': 'FAQPage', '@id': site + '/#questions', mainEntity: faq.map(([name, text]) => ({ '@type': 'Question', name, acceptedAnswer: { '@type': 'Answer', text } })) }
      : { '@type': 'BreadcrumbList', itemListElement: [['Cadence', site + '/'], [path === '/try/' ? 'Try it' : 'Performance', url]].map(([name, item], i) => ({ '@type': 'ListItem', position: i + 1, name, item })) },
  ]
  const tags = { 'og:site_name': 'Cadence', 'og:type': 'website', 'og:url': url, 'og:title': title, 'og:description': about, 'og:image': image, 'og:image:width': '1200', 'og:image:height': '630', 'og:image:alt': 'Slots of warm light in a dark concrete hall, with the words Keyboards are optional' }
  return (
    <Head>
      <title>{title}</title>
      <meta name="description" content={about} />
      <meta name="robots" content="index,follow,max-image-preview:large,max-snippet:-1" />
      <link rel="canonical" href={url} />
      {Object.entries(tags).map(([k, v]) => <meta key={k} property={k} content={v} />)}
      <meta name="twitter:card" content="summary_large_image" />
      <script type="application/ld+json" dangerouslySetInnerHTML={{ __html: JSON.stringify({ '@context': 'https://schema.org', '@graph': graph }).replaceAll('<', '\\u003c') }} />
    </Head>
  )
}
