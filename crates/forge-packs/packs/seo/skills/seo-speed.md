---
name: seo-speed
description: Speed and Core Web Vitals risks judged from HTML, headers and file sizes, with what needs real measurements. Use for slow pages.
---
# SEO speed

Read only. Forge has no Lighthouse and no real user data, so give no timings and no pass or fail for Core Web Vitals. Report risks you can see, and say that real user figures need a connected source.

## Core Web Vitals (as of November 2026, check web.dev before relying on them)
| Metric | Good | Poor |
| --- | --- | --- |
| LCP, main content shown | at most 2.5 s | over 4 s |
| INP, response to input | at most 200 ms | over 500 ms |
| CLS, layout shift | at most 0.1 | over 0.25 |

Google judges them on real visits at the 75th percentile. INP replaced FID in March 2024. They count for ranking, but relevance counts for more.

## What can be seen
Main content (LCP):
- Large HTML, redirects before the page, no compression (Content-Encoding).
- Render-blocking style sheets and scripts in the head.
- Main image found late (set by CSS or script), lazy-loaded, very large or without priority.
- Web fonts with no `font-display`.

Responsiveness (INP):
- Much JavaScript, many third-party scripts (ads, chat, analytics), scripts without async or defer.
- Very large DOM (over about 1,500 elements is a warning sign).

Layout shift (CLS):
- Images, frames and ads without reserved size; content inserted above existing content; late font swaps.

Delivery:
- Static files without caching headers; unminified or obviously duplicated bundles.

With project files, point to the component or config that causes it.

## How to report
Each risk with the address, the file or header seen, its size if you could read it, the likely metric affected and the fix. Say "risk", not "slow". For proof, ask the person to run PageSpeed Insights or the Search Console Core Web Vitals report and share the result. Image detail belongs to seo-images.
