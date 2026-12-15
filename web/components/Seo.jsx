import Head from 'next/head'
import { pages, faq } from '../lib/site.mjs'
import { repo, source } from './common'
import releases from '../lib/releases.json'

const base = process.env.NEXT_PUBLIC_SITE_URL
export default function Seo({ path }) {
  if (!pages[path])
    return (
      <Head>
        <title>Page unavailable | Cadence</title>
        <meta name="robots" content="noindex" />
      </Head>
    )
  const [title, description] = pages[path]
  const url = base + (path === '/' ? '/' : path + '/')
  const image = base + '/preview.png'
  const graph = [
    { '@type': 'WebSite', '@id': base + '/#website', name: 'Cadence', url: base + '/' },
    {
      '@type': path === '/compare' ? 'Article' : 'WebPage',
      url,
      name: title,
      headline: title,
      description,
      inLanguage: 'en',
      image,
      isPartOf: { '@id': base + '/#website' },
    },
  ]
  if (path === '/')
    graph.push(
      {
        '@type': 'SoftwareApplication',
        name: 'Cadence',
        applicationCategory: 'ProductivityApplication',
        operatingSystem: ['macOS', 'Windows', 'Linux'],
        softwareVersion: releases[0].tag_name,
        url,
        image,
        description,
        downloadUrl: base + '/downloads/',
        license: source('LICENSE'),
        sameAs: repo,
        offers: {
          '@type': 'Offer',
          price: '0',
          priceCurrency: 'USD',
          description: 'Free for noncommercial use',
        },
      },
      {
        '@type': 'FAQPage',
        mainEntity: faq.map(([name, text]) => ({
          '@type': 'Question',
          name,
          acceptedAnswer: { '@type': 'Answer', text },
        })),
      },
    )
  else
    graph.push({
      '@type': 'BreadcrumbList',
      itemListElement: ['Cadence', title.split(' | ')[0]].map((name, i) => ({
        '@type': 'ListItem',
        position: i + 1,
        name,
        item: i ? url : base + '/',
      })),
    })
  return (
    <Head>
      <title>{title}</title>
      <meta name="description" content={description} />
      {base && <link rel="canonical" href={url} />}
      <meta name="robots" content="index,follow,max-image-preview:large" />
      <meta property="og:site_name" content="Cadence" />
      <meta property="og:title" content={title} />
      <meta property="og:description" content={description} />
      <meta property="og:type" content={path === '/compare' ? 'article' : 'website'} />
      {base && <meta property="og:url" content={url} />}
      <meta property="og:image" content={image} />
      <meta property="og:image:width" content="1200" />
      <meta property="og:image:height" content="630" />
      <meta property="og:image:alt" content="Cadence — Private voice dictation" />
      <meta name="twitter:card" content="summary_large_image" />
      <meta name="twitter:title" content={title} />
      <meta name="twitter:description" content={description} />
      <meta name="twitter:image" content={image} />
      <script
        type="application/ld+json"
        dangerouslySetInnerHTML={{
          __html: JSON.stringify({ '@context': 'https://schema.org', '@graph': graph }).replaceAll(
            '<',
            '\\u003c',
          ),
        }}
      />
    </Head>
  )
}
