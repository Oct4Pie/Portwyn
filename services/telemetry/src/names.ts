// Names and capsule images for public Steam games, cached in D1. Only games
// already in the public catalogue are looked up, so Steam learns nothing the
// catalogue doesn't show.
import { readBody } from "./index";

/** Found names are checked again after this many days, missing ones sooner. */
export const NAME_DAYS = 30;
export const MISSING_DAYS = 7;
/** Steam lookups per catalogue build; the rest wait for a later build. */
export const LOOKUPS = 40;
const IMAGE_HOSTS = new Set(["shared.akamai.steamstatic.com", "shared.fastly.steamstatic.com", "shared.cloudflare.steamstatic.com",
  "cdn.akamai.steamstatic.com", "cdn.fastly.steamstatic.com", "cdn.cloudflare.steamstatic.com"]);

export interface SteamName { name: string; image: string | null }
interface Row { app_id: number; name: string | null; image: string | null; checked_day: number }

export const fallbackName = (id: number) => `Steam game ${id}`;

/** An https image URL on a Steam CDN host, or null. */
export function steamImage(value: unknown): string | null {
  if (typeof value !== "string" || value.length > 300) return null;
  try {
    const url = new URL(value);
    return url.protocol === "https:" && !url.username && !url.password && !url.port && IMAGE_HOSTS.has(url.hostname)
      && /\.(jpg|png)$/.test(url.pathname) ? url.href : null;
  } catch { return null; }
}

export function cleanGameName(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const name = value.replace(/[\p{Cc}\p{Cf}]/gu, "").replace(/\s+/g, " ").trim().slice(0, 200);
  return name || null;
}

/** Only use capsule URLs already supplied by the public catalogue's
 * metadata refresh. The browser cannot supply the origin or headers. */
export async function steamCover(db: D1Database, id: number, fetcher: typeof fetch = fetch) {
  const url = steamImage(await db.prepare("SELECT image FROM steam_names WHERE app_id=?").bind(id).first("image"));
  if (!url) return null;
  try {
    // Explicitly replace the connecting IP on non-Cloudflare origins.
    const upstream = await fetcher(url, {
      redirect: "manual", signal: AbortSignal.timeout(5000), headers: { "cf-connecting-ip": "0.0.0.0" },
    });
    const max = 1024 * 1024;
    if (upstream.status !== 200 || Number(upstream.headers.get("content-length")) > max) {
      await upstream.body?.cancel();
      return null;
    }
    const bytes = await readBody(upstream, max);
    if (!bytes) return null;
    const starts = (signature: number[]) => signature.every((byte, i) => bytes[i] === byte);
    const type = starts([255, 216, 255]) ? "image/jpeg" : starts([137, 80, 78, 71, 13, 10, 26, 10]) ? "image/png" : null;
    return type ? { bytes, type } : null;
  } catch {
    return null;
  }
}

/** undefined when Steam couldn't be asked; a row with a null name when it has no entry. */
async function lookup(id: number, fetcher: typeof fetch): Promise<Pick<Row, "name" | "image"> | undefined> {
  try {
    const response = await fetcher(`https://store.steampowered.com/api/appdetails?appids=${id}&filters=basic&cc=us&l=english`, {
      redirect: "manual", headers: { "user-agent": "Portwyn compatibility service", accept: "application/json", "cf-connecting-ip": "0.0.0.0" }, signal: AbortSignal.timeout(5000),
    });
    if (!response.ok) return undefined;
    const bytes = await readBody(new Request("https://data.invalid", { method: "POST", body: response.body, duplex: "half" } as RequestInit), 1024 * 1024);
    if (!bytes) return undefined;
    const entry = (JSON.parse(new TextDecoder().decode(bytes)) as Record<string, { success?: boolean; data?: Record<string, unknown> }> | null)?.[String(id)];
    if (!entry || typeof entry.success !== "boolean") return undefined;
    const data = entry.data ?? {};
    const name = entry.success ? cleanGameName(data.name) : null;
    return { name, image: name ? steamImage(data.capsule_imagev5) ?? steamImage(data.capsule_image) ?? steamImage(data.header_image) : null };
  } catch { return undefined; }
}

/**
 * Names for `ids`, with "Steam game <id>" where none is known. Looks up at
 * most `lookups` missing or stale entries, missing ones first. A failed
 * request, or a game Steam no longer lists, keeps the stored name.
 */
export async function steamNames(db: D1Database, ids: number[], today: number, lookups = LOOKUPS, fetcher: typeof fetch = fetch) {
  const wanted = [...new Set(ids.filter((id) => id > 0))];
  const rows = wanted.length ? (await db.prepare("SELECT app_id, name, image, checked_day FROM steam_names WHERE app_id IN (SELECT value FROM json_each(?))")
    .bind(JSON.stringify(wanted)).all<Row>()).results : [];
  const known = new Map(rows.map((r) => [r.app_id, r]));
  const due = wanted.filter((id) => {
    const r = known.get(id);
    return !r || r.checked_day <= today - (r.name ? NAME_DAYS : MISSING_DAYS);
  }).sort((a, b) => Number(known.has(a)) - Number(known.has(b))).slice(0, Math.max(0, lookups));
  const found = await Promise.all(due.map(async (id) => [id, await lookup(id, fetcher)] as const));
  const updates = found.flatMap(([id, r]) => r ? [{ app_id: id, ...r, checked_day: today }] : []);
  if (updates.length) {
    await db.batch(updates.map((r) => db.prepare(`INSERT INTO steam_names VALUES (?,?,?,?) ON CONFLICT(app_id) DO UPDATE SET
      name=COALESCE(excluded.name, steam_names.name),
      image=CASE WHEN excluded.name IS NULL THEN steam_names.image ELSE excluded.image END, checked_day=excluded.checked_day`)
      .bind(r.app_id, r.name, r.image, r.checked_day)));
    for (const r of updates) {
      const old = known.get(r.app_id);
      known.set(r.app_id, r.name || !old ? r : { ...old, checked_day: r.checked_day });
    }
  }
  return new Map<number, SteamName>(wanted.map((id) => {
    const r = known.get(id);
    return [id, { name: r?.name ?? fallbackName(id), image: r?.name ? r.image : null }];
  }));
}
