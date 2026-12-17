import { Html, Head, Main, NextScript } from 'next/document'

// The loading screen is in the page itself, so it shows before any file arrives. lit(1) to lit(3) light its bars:
// page read, page working, first frame of the hall drawn. It never holds anyone back for more than 2.5 seconds.
const start = `var m,d=document.documentElement,n=0;try{m=localStorage.getItem('motion')}catch(e){}d.dataset.motion=m||(matchMedia('(prefers-reduced-motion: reduce)').matches?'off':'on');
d.dataset.load=0;window.lit=function(k){if(k<=n)return;d.dataset.load=n=k;if(k>2)setTimeout(function(){d.dataset.load='open';setTimeout(function(){delete d.dataset.load},900)},140)};
setTimeout(lit,2500,3);addEventListener('DOMContentLoaded',function(){lit(document.querySelector('canvas')?1:3)})`
const bars = [30, 58, 42, 82, 100, 70, 46, 62, 34]
const look = `#load{display:none}html[data-load]{background:#0a0908}
html[data-load] #load{display:block;position:fixed;inset:0;z-index:100;overflow:hidden}
html[data-load]:not([data-load=open]) main *{animation-play-state:paused!important}
#load i{position:absolute;inset:0 0 0 auto;width:50.1%;background:repeating-linear-gradient(270deg,#0000 0 11.9vw,#0007 12vw 12.1vw),linear-gradient(270deg,#14110e,#241d17);transition:transform .8s cubic-bezier(.7,0,.2,1)}
#load i:first-child{inset:0 auto 0 0;transform:scaleX(-1)}
#load p{position:absolute;inset:0;margin:0;display:flex;align-items:center;justify-content:center;gap:15px;transition:opacity .3s}
#load b{width:3px;border-radius:2px;background:#fff0dd;opacity:.13;transition:opacity .35s,box-shadow .35s}
html[data-load='0'] #load b:nth-child(5),html[data-load='1'] #load b:nth-child(n+4):nth-child(-n+6),html[data-load='2'] #load b:nth-child(n+2):nth-child(-n+8),html[data-load='3'] #load b,html[data-load=open] #load b{opacity:1;box-shadow:0 0 18px 3px #ffa85a99,0 0 60px 12px #ff9a4a44}
html[data-load=open] #load{pointer-events:none}html[data-load=open] #load p{opacity:0}
html[data-load=open] #load i{transform:translateX(101%)}html[data-load=open] #load i:first-child{transform:translateX(-101%) scaleX(-1)}
html[data-motion=on] #load b:nth-child(5){animation:wait 1.5s ease-in-out infinite}@keyframes wait{50%{transform:scaleY(.72)}}
html[data-motion=off] #load,html[data-motion=off] #load *{transition:opacity .25s}html[data-motion=off][data-load=open] #load{opacity:0}html[data-motion=off][data-load=open] #load i{transform:none}`
export default function Document() {
  return (
    <Html lang="en">
      <Head>
        <link rel="icon" href="/favicon.png" sizes="180x180" /><link rel="icon" href="/favicon.svg" type="image/svg+xml" /><link rel="apple-touch-icon" href="/favicon.png" />
        <style dangerouslySetInnerHTML={{ __html: look }} /><script dangerouslySetInnerHTML={{ __html: start }} />
      </Head>
      <body><div id="load" aria-hidden="true"><i /><i /><p>{bars.map((h, i) => <b key={i} style={{ height: h * 1.3 }} />)}</p></div><Main /><NextScript /></body>
    </Html>
  )
}
