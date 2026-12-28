// Game stores the service accepts and their title ID formats. Mirrors the
// app's store tokens; "local" (sideloaded games) never leaves the Mac.
// Steam titles keep their Steam app ID as app_id everywhere. Any other store's
// title is stored as app_id = -store_titles.id.

const TABLE = {
  // 480 is Spacewar, the ID unknown titles run under.
  steam: { pattern: /^[1-9][0-9]{0,9}$/, check: (id: string) => Number(id) <= 0xffffffff && id !== "480" },
  epic: { pattern: /^(?!.*\.\.)[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/ },
  gog: { pattern: /^[1-9][0-9]{0,19}$/ },
  amazon: { pattern: /^(?!.*\.\.)[A-Za-z0-9][A-Za-z0-9._-]{0,95}$/ },
} satisfies Record<string, { pattern: RegExp; check?: (id: string) => boolean }>;

export type Store = keyof typeof TABLE;
export const STORES = Object.keys(TABLE) as [Store, ...Store[]];
export interface StoreTitle { store: Store; store_app_id: string }

export function validStoreId(store: string, id: string): store is Store {
  if (!Object.hasOwn(TABLE, store)) return false;
  const entry: { pattern: RegExp; check?: (id: string) => boolean } = TABLE[store as Store];
  return entry.pattern.test(id) && (entry.check?.(id) ?? true);
}

/** A Steam app ID in a URL path; 480 is allowed for reads. */
export function steamPathId(text: string): number | null {
  if (!TABLE.steam.pattern.test(text)) return null;
  const id = Number(text);
  return id <= 0xffffffff ? id : null;
}

/** A numeric Steam app ID as uploads carry it. */
export const steamAppId = (n: number) => Number.isInteger(n) && n >= 1 && n <= 0xffffffff && n !== 480;

/**
 * A store title's app_id in SQL, bound to (store, store_app_id). NULL until
 * the title has a row; uploads mint rows in their acceptance transaction.
 */
export const STORE_APP_ID = "(SELECT -id FROM store_titles WHERE store = ? AND store_app_id = ?)";

/** Store and ID behind negative app_ids; Steam IDs are not looked up. */
export async function storeTitles(db: D1Database, appIds: number[]): Promise<Map<number, StoreTitle>> {
  const ids = [...new Set(appIds.filter((id) => id < 0).map((id) => -id))];
  if (!ids.length) return new Map();
  const rows = await db.prepare("SELECT id, store, store_app_id FROM store_titles WHERE id IN (SELECT value FROM json_each(?))")
    .bind(JSON.stringify(ids)).all<{ id: number; store: Store; store_app_id: string }>();
  return new Map(rows.results.map((r) => [-r.id, { store: r.store, store_app_id: r.store_app_id }]));
}

/** "steam:570" or "epic:Sugar" for admin views; null for Portwyn itself (0). */
export function titleLabel(appId: number, names: Map<number, StoreTitle>): string | null {
  if (appId > 0) return `steam:${appId}`;
  if (appId === 0) return null;
  const t = names.get(appId);
  return t ? `${t.store}:${t.store_app_id}` : `unknown:${-appId}`;
}

/** Admin rows keyed by `steam_app_id` (an internal app_id): adds `title`, nulls non-Steam IDs. */
export async function labelRows<T extends { steam_app_id?: unknown }>(db: D1Database, rows: T[]) {
  const names = await storeTitles(db, rows.map((r) => Number(r.steam_app_id)));
  return rows.map((r) => {
    const id = Number(r.steam_app_id);
    return { title: titleLabel(id, names), ...r, steam_app_id: id > 0 ? id : null };
  });
}
