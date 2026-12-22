---
name: seo-technical
description: Technical SEO check: crawling, indexing, redirects, HTTPS and headers, addresses, mobile basics and pages that need JavaScript.
---
# Technical SEO

Read only. Do not test for weaknesses, send unusual requests or change anything. Start from `forge_read("seo.findings", {"site": 1})` and `seo.pages`; verify samples with your web reading.

## Crawling
- robots.txt: reachable, valid, not blocking pages or files needed to show them. A server error on robots.txt can stop crawling altogether; a missing file allows everything.
- Important pages reachable by plain `<a href>` links within about 3 clicks of home.
- As of 2026 Googlebot reads only the first 2 MB of an HTML file; keep main content and structured data inside it. Check Google's crawling documentation before relying on it.

## Indexing
- Status codes: no broken internal links; missing pages answer 404 or 410, not 200.
- noindex, in HTML or header: intended or accidental.
- Canonical: self-referencing or correct, never combined with noindex, same in raw and script-built HTML.
- Duplicates: parameters, www and non-www, http and https, trailing slash.
- Paginated lists: each page has its own crawlable address and canonical. Google no longer uses rel=next and rel=prev (announced 2019).

## Redirects and addresses
One hop, permanent for permanent moves. Lowercase, hyphenated, readable, consistent. Very long addresses (over about 100 characters) are worth a look.

## Security
HTTPS everywhere, valid certificate, http redirects to https, no mixed content. Headers such as Content-Security-Policy, Strict-Transport-Security, X-Content-Type-Options and Referrer-Policy are good practice for trust, not a confirmed ranking signal; report them as low.

## Mobile
Viewport tag, no horizontal scroll, readable text, tap targets at least 24 by 24 CSS pixels (WCAG 2.2 AA). Google indexes mainly with a mobile crawler, so content, robots tags, titles and structured data should match on small screens. Flag full-page interstitials.

## JavaScript
The crawler does not run JavaScript. Compare the raw HTML with what the project code renders. Title, canonical, robots, structured data and main content belong in the server's HTML. Google does not render pages that answer other than 200. If you cannot see the rendered page, say rendering was not compared.

## Out of scope here
Sitemap files (seo-sitemap), structured data detail (seo-schema), timings (seo-speed), AI crawler rules (seo-ai-search).

## Report
Findings by severity with address, evidence, fix and how to verify. Areas you could not check are "not checked".
