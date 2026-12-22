---
name: ads-tracking
description: Check that ad conversion tracking is correct: events, deduplication, consent and reconciliation with real sales. Use before trusting results or launching.
---
# Ads tracking

A tag or API connection existing does not prove measurement is right.

## Per event
Name and business definition, time and source, unique ID, order or lead ID where lawful, value and currency including refunds, browser, server or offline origin, deduplication key, consent state, primary or secondary role, attribution window, whether bidding uses it, CRM acceptance.

## Test
1. Trace one real test event: action, browser request, server request, platform receipt, deduplication, report, CRM record.
2. Compare totals over a window old enough for conversion lag.
3. Look for duplicates, missing IDs, bad values or currencies, clock skew, events sent before consent.
4. Confirm only real business outcomes steer bidding.
5. Test refunds, cancellations, cross-domain and payment redirects, retries (no double count).

Deduplication fields differ per platform; follow each platform's documentation. Hashing is not consent. Do not send sensitive data. For EEA traffic on Google, check consent mode sends ad_storage, analytics_storage, ad_user_data and ad_personalization (stated by the source, checked 2026-12-01).

Critical: no primary event, proven double counting, sensitive data sent without permission, wrong value or currency, bidding on a non-business event. A missing server integration alone is a gap, not critical.

Report what was tested, environment, window, consent states, evidence, gaps, confidence and who fixes each. Screenshots of settings prove nothing on their own. Changes to the site or account are proposals.
