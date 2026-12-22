---
name: seo-hreflang
description: Check or draft hreflang for sites in several languages or regions: self and return links, codes, canonicals, sitemap or header form.
---
# SEO hreflang

Read only unless asked to change project files.

## Find
Read the alternates in the head, the HTTP `Link` header and the sitemap. Map which pages are versions of each other (path, subdomain or domain, `lang` attribute). Check a sample of each template and say how many sets you checked.

## Rules
- Each page lists itself and every other version.
- Links are returned: if A names B, B names A. One-way pairs are ignored.
- Full addresses, same protocol, exactly equal to each page's canonical address (including trailing slash).
- Only canonical, indexable, 200 pages belong in a set.
- Language is ISO 639-1 (`en`, `ja`, not `eng` or `jp`), optionally a script (`zh-Hant`, `zh-Hans`) and a region from ISO 3166-1 (`en-GB`, not `en-UK`; `EU` and Latin America are not regions). A region alone is invalid.
- `x-default` for the fallback or language chooser, at most one per set.
- One method is enough: head tags for small sets, headers for files such as PDFs, sitemap for large sites and several domains. Two methods that disagree are a fault.

Hreflang is a hint about which version to show. It does not translate anything or raise ranking.

## Sitemap form
Add `xmlns:xhtml="http://www.w3.org/1999/xhtml"`. Each version has its own `url` entry containing `xhtml:link rel="alternate"` for all versions, itself included.

## Also worth flagging
Untranslated text on a translated page, unreviewed machine translation, mismatched titles and descriptions, and versions clearly behind the main one.

## Report
A table of sets checked (language, address, self, returned, canonical), then findings with proof. High: missing return or self links, broken or non-canonical targets, wrong codes. Draft corrected tags from real addresses only.
