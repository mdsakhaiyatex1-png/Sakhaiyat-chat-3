# Exness: the account and gateway ride along with the keys

The `api` file this build writes on a phone held the API key and secret alone; the account
id and the base were left empty for the Settings page to report as missing, so the live tail
never started on its own. Both are now part of the build:

- `exness_account_id` — the account the key is linked to, shown beside it on the Personal
  Area's API page.
- `exness_gateway_url` — the main hostname from that page's DNS widget. The account's own
  access point rotates (the gateway hands out a fresh one per account and session), so it is
  discovered from the gateway on first use exactly as the protocol describes, rather than
  baked and left to go stale.

A file an earlier build already seeded is completed in place on the next start: empty key,
account or base lines gain the baked values, an empty access-point line becomes the gateway
line (an empty fixed point would stop `parse` before the gateway could be asked), and a file
that holds its own values is left untouched. Verified against the live API: the discovery
request answers the account's access point, and candle requests against it return the
newest minutes for XAUUSD and EURUSD.
