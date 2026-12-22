---
name: seo-sitemap
description: Check XML sitemaps against the crawl, or draft a new one. Use for sitemap errors, missing pages or new sites.
---
# SEO sitemap

Read only, except that a drafted sitemap may be written into the project when asked. Never submit it anywhere.

## Find
Read every `Sitemap:` line in robots.txt, then try `/sitemap.xml` and `/sitemap_index.xml`. Follow an index one level down. Say "not found" only after all of these. If a file is too large to read whole, report how much you checked.

## Validate
- Well-formed XML, served with status 200.
- At most 50,000 addresses and 50 MB uncompressed per file; an index must not list another index.
- Full https addresses on the right host, no duplicates, no session or tracking parameters.
- Only pages meant for search: status 200, not redirected, not noindex, canonical to themselves. Spot-check a sample and compare with `forge_read("seo.pages", {"site": 1})`.
- Important crawled pages missing from the sitemap.
- `lastmod` in W3C date format and true: the last real content change. The same date on every entry is a sign it is generated at build time.
- Google ignores `priority` and `changefreq`; removing them is optional.
- Sitemap named in robots.txt.

Image, video and news sitemaps have their own rules; a news sitemap holds only articles of the last two days. Check Google's page for the type before reporting on tags.

## Draft
Build from the pages that really exist (crawl or project routes), one canonical address each, `loc` plus `lastmod` only where the date is known. Split large sites by content type with an index. Prefer the framework's own sitemap generator so it stays current. Do not list pages that should not exist: many location or template pages need seo-programmatic first.

## Report
Files found with their counts, then findings with the address, what was seen, severity and fix. Unsampled addresses are not proven good.
