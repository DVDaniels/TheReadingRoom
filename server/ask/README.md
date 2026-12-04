# Ask and Librarian server

A small Cloudflare Worker that sits between the app and Claude. It:

1. holds the Claude key, so the key is never inside the app;
2. asks Apple whether the person has The Reading Room Plus (App Store Server API);
3. counts each member's questions per month (200 Ask, 10 Librarian; change `ASK_LIMIT` / `LIBRARIAN_LIMIT` in `wrangler.toml`);
4. sends the question to Claude (Claude Haiku 5.5 for Ask, Claude Opus 5.5 for Librarian) and streams the answer back.

It keeps no questions or answers. The only things it stores are a monthly count and, for a few hours, Apple's yes or no, both keyed by the anonymous subscription id Apple gives each purchase.

## One-time setup (David)

All sign-ins are yours; keys go into GitHub's secret settings, never into chat.

1. **Cloudflare.** Make a free account at dash.cloudflare.com. When it asks for a workers.dev subdomain, pick `readingroomapp` (the app expects `readingroom-ask.readingroomapp.workers.dev`). Then My Profile › API Tokens › Create Token › "Edit Cloudflare Workers" template. Copy the token, and your Account ID from the Workers page.
2. **Anthropic.** Sign in at console.anthropic.com, add a payment method, and create an API key under API keys. Under Limits, set a monthly spend limit you're comfortable with, as a safety net.
3. **Apple.** App Store Connect › Users and Access › Integrations › In-App Purchase › generate a key. Note its Key ID and download the .p8 file (Apple only lets you download it once).
4. **GitHub.** Repository › Settings › Secrets and variables › Actions › New repository secret, for each of: `CLOUDFLARE_API_TOKEN`, `CLOUDFLARE_ACCOUNT_ID`, `ANTHROPIC_API_KEY`, `APPLE_IAP_KEY_ID`, `APPLE_IAP_KEY_P8` (paste the whole .p8 file). `APPLE_API_ISSUER` is already there.
5. Run the **Ask server** workflow (Actions › Ask server › Run workflow).

## Costs

- Cloudflare: free plan to start (100,000 requests a day; the monthly counts allow about 1,000 questions a day across everyone). $5 a month if it outgrows that.
- Claude, billed by Anthropic: about 0.06¢ per Ask question on Haiku 5.5, and a few cents per Librarian question on Opus 5.5.

## Working on it

`npm install`, then `npm run check` to type-check and `npx wrangler dev` to run it locally (it needs the secrets in a `.dev.vars` file, which git ignores).
