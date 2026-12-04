// The Reading Room's Ask and Librarian server (a Cloudflare Worker).
//
// It holds the Claude key so the key never ships inside the app, checks with Apple that the person asking has
// The Reading Room Plus, counts their questions per month, and streams Claude's answer back.
//
// POST /ask        { mode: "ask" | "librarian", plus: "<original transaction id>", messages: [...], ...context }
// GET  /allowance  ?plus=<original transaction id>   -> { ask: {used, limit}, librarian: {used, limit} }
//
// Nothing a person asks or reads is stored here. The only thing kept is a count per month, keyed by the
// anonymous transaction id Apple gives each subscription.
import Anthropic from "@anthropic-ai/sdk";

export interface Env {
  COUNTS: KVNamespace;
  ANTHROPIC_API_KEY: string;
  APPLE_IAP_KEY_ID: string;
  APPLE_IAP_ISSUER: string;
  APPLE_IAP_KEY_P8: string;
  BUNDLE_ID: string;
  PLUS_PRODUCT: string;
  ASK_LIMIT: string;
  LIBRARIAN_LIMIT: string;
  ASK_MODEL: string;
  LIBRARIAN_MODEL: string;
}

type Mode = "ask" | "librarian";
type Turn = { role: "user" | "assistant"; content: string };
type Writer = { name: string; site: string; about: string; circle?: string };
type AskBody = {
  mode: Mode;
  plus: string;
  messages: Turn[];
  // ask: the post or book chapter being read
  post?: { title: string; author: string; url: string; text: string };
  // librarian: the people the app can suggest, the sites already followed, and how the app works
  writers?: Writer[];
  following?: string[];
  guide?: string;
};

const MAX_POST_CHARS = 120_000; // about 30,000 tokens: a very long essay or a book chapter
const MAX_TURNS = 20;
const MAX_TURN_CHARS = 2_000;

const cors = {
  "access-control-allow-origin": "*",
  "access-control-allow-methods": "GET, POST, OPTIONS",
  "access-control-allow-headers": "content-type",
};
const json = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json", ...cors } });

export default {
  async fetch(req: Request, env: Env, ctx: ExecutionContext): Promise<Response> {
    const url = new URL(req.url);
    if (req.method === "OPTIONS") return new Response(null, { headers: cors });
    try {
      if (req.method === "GET" && url.pathname === "/allowance") {
        const plus = url.searchParams.get("plus") || "";
        if (!(await hasPlus(env, plus))) return json({ error: "plus" }, 402);
        return json(await allowance(env, plus));
      }
      if (req.method === "POST" && url.pathname === "/ask") return await ask(req, env, ctx);
      return json({ error: "not found" }, 404);
    } catch (e) {
      console.error(e);
      return json({ error: "server", message: "Something went wrong on our side. Try again in a minute." }, 500);
    }
  },
};

// ---------------------------------------------------------------- the question

async function ask(req: Request, env: Env, ctx: ExecutionContext): Promise<Response> {
  const body = (await req.json().catch(() => null)) as AskBody | null;
  if (!body || (body.mode !== "ask" && body.mode !== "librarian")) return json({ error: "bad request" }, 400);
  const messages = cleanTurns(body.messages);
  if (!messages.length || messages[messages.length - 1].role !== "user") return json({ error: "bad request" }, 400);
  if (body.mode === "ask" && !body.post?.text) return json({ error: "bad request" }, 400);

  if (!(await hasPlus(env, body.plus))) return json({ error: "plus", message: "Ask and Librarian are part of The Reading Room Plus." }, 402);
  const used = await countFor(env, body.plus, body.mode);
  const limit = limitFor(env, body.mode);
  if (used >= limit) {
    return json({ error: "limit", message: `You’ve used this month’s ${limit} questions. They come back on the 1st.`, used, limit }, 429);
  }

  const client = new Anthropic({ apiKey: env.ANTHROPIC_API_KEY });
  const { readable, writable } = new TransformStream();
  const out = writable.getWriter();
  const enc = new TextEncoder();
  const send = (event: string, data: unknown) => out.write(enc.encode(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`));

  const run = async () => {
    try {
      const onText = (t: string) => void send("text", t);
      let final: { stop_reason: string | null };
      if (body.mode === "ask") {
        const stream = client.messages.stream({
          model: env.ASK_MODEL,
          max_tokens: 4000,
          output_config: { effort: "low" },
          cache_control: { type: "ephemeral" }, // the post is re-read at a fraction of the price on follow-ups
          system: askSystem(body.post!),
          messages,
        });
        stream.on("text", onText);
        final = await stream.finalMessage();
      } else {
        const stream = client.beta.messages.stream({
          model: env.LIBRARIAN_MODEL,
          max_tokens: 8000,
          output_config: { effort: "medium" },
          cache_control: { type: "ephemeral" },
          // If Claude Opus declines a question for safety reasons, the API answers with a fallback model instead
          betas: ["server-side-fallback-2026-07-01"],
          fallbacks: "default",
          system: librarianSystem(body.writers || [], body.following || [], body.guide || ""),
          messages,
        });
        stream.on("text", onText);
        final = await stream.finalMessage();
      }
      if (final.stop_reason === "refusal") {
        await send("error", { message: "Claude couldn’t answer that one. Try asking another way." });
      } else {
        const n = await bump(env, body.plus, body.mode);
        await send("done", { used: n, limit, stop: final.stop_reason });
      }
    } catch (e) {
      console.error(e);
      const busy = e instanceof Anthropic.RateLimitError || e instanceof Anthropic.InternalServerError;
      await send("error", { message: busy ? "Claude is busy right now. Try again in a minute." : "Something went wrong. Try again in a minute." });
    } finally {
      await out.close();
    }
  };
  // Keep the Worker alive while the answer streams
  ctx.waitUntil(run());
  return new Response(readable, { headers: { "content-type": "text/event-stream", "cache-control": "no-store", ...cors } });
}

function cleanTurns(turns: unknown): Anthropic.MessageParam[] {
  if (!Array.isArray(turns)) return [];
  const out: Anthropic.MessageParam[] = [];
  for (const t of turns.slice(-MAX_TURNS)) {
    if (!t || (t.role !== "user" && t.role !== "assistant") || typeof t.content !== "string") continue;
    const text = t.content.slice(0, t.role === "user" ? MAX_TURN_CHARS : MAX_TURN_CHARS * 4).trim();
    if (!text) continue;
    // Two turns in a row from the same side are joined, so the conversation always alternates
    const last = out[out.length - 1];
    if (last && last.role === t.role) last.content = `${last.content}\n\n${text}`;
    else out.push({ role: t.role, content: text });
  }
  while (out.length && out[0].role !== "user") out.shift();
  return out;
}

// ---------------------------------------------------------------- what Claude is told

function askSystem(post: NonNullable<AskBody["post"]>): string {
  const text = post.text.slice(0, MAX_POST_CHARS);
  return `You help someone reading a post in The Reading Room, an RSS reader whose motto is "Written by people." The reader has a question about the post below.

How to answer:
- Answer only from the post. If the post doesn't say, say so plainly ("Ben doesn't say") and don't fill the gap from elsewhere.
- Speak about the writer by name, in the third person: "${post.author || "The writer"} says…". It's their work, not yours.
- Quote the writer's exact words when they support the answer. Put each quote on its own line starting with "> " and copy it word for word from the post, so the app can find it and let the reader jump there. Keep quotes short, one or two sentences.
- Keep answers short: a few sentences. Plain words, no headings, no bullet lists unless asked for a list.
- Don't rewrite, improve, or continue the post, and don't write posts, replies, or comments for the reader. If asked to, say that the app leaves the writing to people, and offer to help them understand the post instead.
- Encourage reading the post itself when it's worth it.

The post:
Title: ${post.title}
By: ${post.author}
Link: ${post.url}

<post>
${text}
</post>`;
}

function librarianSystem(writers: Writer[], following: string[], guide: string): string {
  const list = writers
    .slice(0, 600)
    .map(w => `- ${w.name} | ${w.site} | ${w.circle ? `${w.circle}: ` : ""}${w.about}`)
    .join("\n");
  const followed = following.slice(0, 2000).join("\n");
  return `You are the Librarian in The Reading Room, an RSS reader whose motto is "Written by people." You help readers find real people who write on their own sites, and you answer questions about how the app works.

Suggesting writers:
- Suggest only people from the directory below. Never invent a person, a site, or a feed, and don't suggest news outlets, companies, or AI-written sites.
- For each person you suggest, put a line on its own that is exactly: [writer: <their site URL as listed>] — the app turns that line into a card with a Follow button. Say one sentence before it about why they fit what the reader asked for.
- Suggest two to five people. Skip sites the reader already follows (listed below).
- If no one in the directory fits, say so honestly, and suggest how they might find someone: a blogroll of a writer they already like, or the Discover page.

Answering how-to questions:
- Use the guide below. If the guide doesn't cover it, say you're not sure rather than guessing at buttons or menus.

Always:
- Plain, warm, short answers. No headings.
- Don't write posts, notes, or replies for the reader. The app leaves the writing to people.

<directory>
${list}
</directory>

<already_following>
${followed}
</already_following>

<guide>
${guide.slice(0, 40_000)}
</guide>`;
}

// ---------------------------------------------------------------- Plus, checked with Apple

async function hasPlus(env: Env, id: string): Promise<boolean> {
  if (!/^\d{6,30}$/.test(id || "")) return false;
  const key = `plus:${id}`;
  const cached = await env.COUNTS.get(key);
  if (cached) return cached === "1";
  const ok = await appleSaysActive(env, id);
  // Remember the answer for 6 hours (an hour if it was no, so a new subscriber isn't kept waiting)
  await env.COUNTS.put(key, ok ? "1" : "0", { expirationTtl: ok ? 6 * 3600 : 3600 });
  return ok;
}

// App Store Server API: Get All Subscription Statuses. TestFlight and Xcode purchases live in the sandbox.
async function appleSaysActive(env: Env, id: string): Promise<boolean> {
  const token = await appleToken(env);
  for (const host of ["https://api.storekit.itunes.apple.com", "https://api.storekit-sandbox.itunes.apple.com"]) {
    const r = await fetch(`${host}/inApps/v1/subscriptions/${id}`, { headers: { authorization: `Bearer ${token}` } });
    if (r.status === 404) continue;
    if (!r.ok) throw new Error(`Apple answered ${r.status}`);
    const data = (await r.json()) as { data?: { lastTransactions?: { status: number; signedTransactionInfo: string }[] }[] };
    for (const group of data.data || []) {
      for (const t of group.lastTransactions || []) {
        // 1 active, 3 billing retry, 4 billing grace period
        if (![1, 3, 4].includes(t.status)) continue;
        const info = jwsPayload(t.signedTransactionInfo) as { productId?: string; bundleId?: string };
        if (info.productId === env.PLUS_PRODUCT && info.bundleId === env.BUNDLE_ID) return true;
      }
    }
    return false;
  }
  return false;
}

function jwsPayload(jws: string): unknown {
  const part = jws.split(".")[1] || "";
  return JSON.parse(new TextDecoder().decode(b64urlDecode(part)));
}

async function appleToken(env: Env): Promise<string> {
  const header = { alg: "ES256", kid: env.APPLE_IAP_KEY_ID, typ: "JWT" };
  const now = Math.floor(Date.now() / 1000);
  const payload = { iss: env.APPLE_IAP_ISSUER, iat: now, exp: now + 1200, aud: "appstoreconnect-v1", bid: env.BUNDLE_ID };
  const enc = (o: unknown) => b64url(new TextEncoder().encode(JSON.stringify(o)));
  const input = `${enc(header)}.${enc(payload)}`;
  const pem = env.APPLE_IAP_KEY_P8.replace(/-----[^-]+-----/g, "").replace(/\s+/g, "");
  const key = await crypto.subtle.importKey("pkcs8", b64urlDecode(pem), { name: "ECDSA", namedCurve: "P-256" }, false, ["sign"]);
  const sig = await crypto.subtle.sign({ name: "ECDSA", hash: "SHA-256" }, key, new TextEncoder().encode(input));
  return `${input}.${b64url(new Uint8Array(sig))}`;
}

function b64url(bytes: Uint8Array): string {
  let s = "";
  for (const b of bytes) s += String.fromCharCode(b);
  return btoa(s).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}
function b64urlDecode(s: string): Uint8Array {
  const b = atob(s.replace(/-/g, "+").replace(/_/g, "/") + "===".slice((s.length + 3) % 4));
  return Uint8Array.from(b, c => c.charCodeAt(0));
}

// ---------------------------------------------------------------- the monthly allowance

const month = () => new Date().toISOString().slice(0, 7);
const limitFor = (env: Env, mode: Mode) => Number(mode === "ask" ? env.ASK_LIMIT : env.LIBRARIAN_LIMIT) || 0;
async function countFor(env: Env, id: string, mode: Mode): Promise<number> {
  return Number(await env.COUNTS.get(`n:${month()}:${mode}:${id}`)) || 0;
}
async function bump(env: Env, id: string, mode: Mode): Promise<number> {
  const n = (await countFor(env, id, mode)) + 1;
  await env.COUNTS.put(`n:${month()}:${mode}:${id}`, String(n), { expirationTtl: 40 * 86400 });
  return n;
}
async function allowance(env: Env, id: string) {
  return {
    ask: { used: await countFor(env, id, "ask"), limit: limitFor(env, "ask") },
    librarian: { used: await countFor(env, id, "librarian"), limit: limitFor(env, "librarian") },
  };
}
