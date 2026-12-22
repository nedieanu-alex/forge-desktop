---
name: blog-schema
description: Write and check JSON-LD structured data for one blog post. Use when asked for schema or JSON-LD.
---
# Blog schema

Every value must match the visible page. Never invent dates, profiles, `sameAs` links, credentials or video figures; leave unknown properties out. First check whether the site or CMS already emits this markup, to avoid duplicates.

Use one `@graph` with stable `@id` links:
- BlogPosting: headline, description, datePublished, dateModified (ISO 8601 with time zone), author, publisher, image, mainEntityOfPage.
- Person (author): name, url or sameAs, jobTitle if shown.
- Organization: name, url, logo.
- BreadcrumbList: positions from 1.
- ImageObject or VideoObject only when the asset exists, with real dimensions and metadata.

Google support as stated by the source, checked 2026-10 (recheck the Search Central changelog before relying on it):
- Article markup has no required properties; author, dates, headline and image are recommended.
- FAQ rich results ended 2026-05-07. FAQPage is optional entity markup only, for a visible FAQ.
- HowTo rich results ended in 2023.
- QAPage is only for one question where users submit answers, not for editorial FAQs.
- No special markup is required for AI search features.

Build the JSON with a JSON encoder where code generates it, and escape `<` as `\u003c` inside the script tag so titles cannot break out. Then check that every `@id` reference resolves, dates are consistent and URLs are absolute. Suggest the person run Google's Rich Results Test. Write to a separate file unless asked to edit the post.
