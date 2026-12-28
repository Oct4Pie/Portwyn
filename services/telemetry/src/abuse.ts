// Sender tags and proof of work for uploads.

const encoder = new TextEncoder();

function hex(bytes: ArrayBuffer | Uint8Array, length = Infinity): string {
  return [...new Uint8Array(bytes).slice(0, length)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

/** Smallest accepted SOURCE_TAG_SECRET; shorter or absent secrets fail closed. */
export const MIN_SECRET_LENGTH = 32;

/**
 * What counts as one sender: the IPv4 address, or the first 64 bits of an
 * IPv6 address, because one connection can use any address below that.
 */
export function senderAddress(address: string | undefined): string | undefined {
  if (!address?.includes(":")) return address;
  const mapped = /^::ffff:(\d+\.\d+\.\d+\.\d+)$/i.exec(address);
  if (mapped) return mapped[1];
  const [head = "", tail] = address.toLowerCase().split("::");
  const front = head ? head.split(":") : [];
  const back = tail ? tail.split(":") : [];
  const words = tail === undefined ? front
    : [...front, ...Array(Math.max(0, 8 - front.length - back.length)).fill("0"), ...back];
  return `${words.slice(0, 4).map((word) => word.replace(/^0+(?=.)/, "")).join(":")}::/64`;
}

/**
 * The network of a sender, from senderAddress(): the /48 of an IPv6 address, which
 * is the most a provider gives one customer, or the /24 of an IPv4 address.
 */
export function senderNetwork(sender: string): string {
  return sender.includes(":") ? `${sender.split(":").slice(0, 3).join(":")}::/48`
    : `${sender.split(".").slice(0, 3).join(".")}.0/24`;
}

/** The /56 of an IPv6 sender, which is what most homes get, or the IPv4 address. */
export function senderHome(sender: string): string {
  if (!sender.includes(":")) return sender;
  const words = sender.split(":");
  return `${words.slice(0, 3).join(":")}:${(parseInt(words[3], 16) & 0xff00).toString(16)}::/56`;
}

/**
 * One sender for the daily caps, rate limits and "enough senders" floors of sessions,
 * ratings, requests and incidents: a /56 holds 256 /64s, so those would let one home
 * pass as many.
 */
export function homeAddress(address: string | undefined): string | undefined {
  const sender = senderAddress(address);
  return sender && senderHome(sender);
}

export interface Sender { source: string; home: string; network: string; v6: boolean }
/** The day's codes for a sender, its home and its network. */
export async function senderTags(secret: string, sender: string, day: number): Promise<Sender> {
  const [source, home, network] = await Promise.all([sender, senderHome(sender), senderNetwork(sender)]
    .map((address) => sourceTag(secret, address, day)));
  return { source, home, network, v6: sender.includes(":") };
}

/**
 * A daily-rotating anonymous sender code: HMAC-SHA-256 over the edge-supplied
 * address and the UTC day, keyed with a server secret, truncated to 64 bits.
 * Without the secret the address cannot be recovered or linked across days.
 * Never accept a tag from the client.
 */
export async function sourceTag(secret: string, address: string, day: number): Promise<string> {
  const key = await crypto.subtle.importKey("raw", encoder.encode(secret), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  const mac = await crypto.subtle.sign("HMAC", key, encoder.encode(`portwyn-source-v1\n${day}\n${address}`));
  return hex(mac, 8);
}

export const PROOF_HEADER = "portwyn-proof";
/** A proof is valid for this many minutes either side of the server clock. */
export const PROOF_WINDOW_MINUTES = 10;

/** SHA-256 of the proof input; the client searches nonces until it has `bits` leading zero bits. */
export async function proofDigest(body: Uint8Array, minute: number, nonce: string): Promise<Uint8Array> {
  const bodyHash = hex(await crypto.subtle.digest("SHA-256", body));
  const input = encoder.encode(`portwyn-pow-v1\n${minute}\n${bodyHash}\n${nonce}`);
  return new Uint8Array(await crypto.subtle.digest("SHA-256", input));
}

export function leadingZeroBits(digest: Uint8Array): number {
  let bits = 0;
  for (const byte of digest) {
    if (byte === 0) {
      bits += 8;
      continue;
    }
    return bits + Math.clz32(byte) - 24;
  }
  return bits;
}

/**
 * Checks `portwyn-proof: v1:<unix minute>:<nonce>`. The proof is bound to the
 * exact body and a self-chosen minute near the server's clock, so it cannot
 * be precomputed far ahead or reused for another batch. Replaying the same
 * batch is harmless: its event IDs are already seen and nothing new is stored.
 */
export async function proofValid(header: string | null, body: Uint8Array, nowMs: number, bits: number): Promise<boolean> {
  const match = header?.match(/^v1:([0-9]{1,12}):([0-9a-f]{1,32})$/);
  if (!match) return false;
  const minute = Number(match[1]);
  if (Math.abs(minute - Math.floor(nowMs / 60_000)) > PROOF_WINDOW_MINUTES) return false;
  return leadingZeroBits(await proofDigest(body, minute, match[2])) >= bits;
}

export const TESTER_HEADER = "x-portwyn-tester";
const TESTER_TOKEN = /^[A-Za-z0-9_-]{32,256}$/;

/**
 * True when the header holds a token whose SHA-256 is listed in
 * TESTER_TOKEN_HASHES (comma-separated lowercase hex). It only labels a
 * session as the project's own test run; a wrong token is ignored.
 */
export async function testerToken(header: string | undefined, hashes: string | undefined): Promise<boolean> {
  if (!header || !hashes || !TESTER_TOKEN.test(header)) return false;
  const given = encoder.encode(hex(await crypto.subtle.digest("SHA-256", encoder.encode(header))));
  let match = false;
  for (const hash of hashes.split(",").map((h) => h.trim()).filter((h) => /^[0-9a-f]{64}$/.test(h))) {
    if (crypto.subtle.timingSafeEqual(given, encoder.encode(hash))) match = true;
  }
  return match;
}
