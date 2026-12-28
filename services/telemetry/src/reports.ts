// Problem reports a tester chose to send from Portwyn's Review Your Report
// screen. Unlike summaries they hold logs and text, so they are never
// aggregated or public: they go to R2 under reports/, are read only with the
// admin token, and are deleted after REPORT_RETENTION_DAYS. Nothing about the
// caller is stored with a report; src/quota.ts counts a sender's day apart from it.
import * as z from "zod/mini";
import { validStoreId } from "./stores";

/** 10 characters from a 32-letter alphabet without 0/O/1/I; the app shows it as XXXXX-XXXXX. */
export const REPORT_ID = /^[2-9A-HJ-NP-Z]{10}$/;
/** A 4 MiB PNG in base64, eight 64 KiB log tails, description and summary. */
export const MAX_REPORT = 8 * 1024 * 1024;
const MAX_LOG = 256 * 1024;

const base64 = z.string().check(z.maxLength(6 * 1024 * 1024), z.regex(/^[A-Za-z0-9+/]*={0,2}$/));

/** Mirror of ReportPreview::create in crates/portwyn-app/src/telemetry_store.rs. */
export const report = z.strictObject({
  schema_version: z.literal(1),
  report_id: z.string().check(z.regex(REPORT_ID)),
  // The app's own SessionRecord, kept as sent for whoever reads the report.
  summary: z.record(z.string(), z.unknown()),
  description: z.string().check(z.maxLength(64 * 1024)),
  logs: z.record(z.string().check(z.regex(/^log-[1-8]$/)), z.string().check(z.maxLength(MAX_LOG))),
  screenshot: z.optional(z.strictObject({ format: z.literal("png"), base64 })),
});
export type Report = z.output<typeof report>;

export const reportKey = (id: string) => `reports/${id}.json`;

/** The reported game: `identity.title` from current apps, `identity.steam_app_id` from older ones. */
function reportTitle(summary: Record<string, unknown>): { store: string; store_app_id: string } | null {
  const identity = summary.identity as { title?: { store?: unknown; store_app_id?: unknown }; steam_app_id?: unknown } | undefined;
  const { store, store_app_id: id } = identity?.title ?? {};
  if (typeof store === "string" && typeof id === "string" && validStoreId(store, id)) return { store, store_app_id: id };
  const steam = identity?.steam_app_id;
  return typeof steam === "number" && validStoreId("steam", String(steam)) ? { store: "steam", store_app_id: String(steam) } : null;
}

/** What the admin list shows without opening each report. */
export function reportMetadata(r: Report): Record<string, string> {
  const title = reportTitle(r.summary);
  const outcomes = Array.isArray(r.summary.outcomes) ? r.summary.outcomes as { class?: unknown }[] : [];
  const outcome = typeof outcomes[0]?.class === "string" ? outcomes[0].class : "";
  const game: Record<string, string> = !title ? {} : title.store === "steam" ? { steam_app_id: title.store_app_id }
    : { store: title.store, store_app_id: title.store_app_id };
  return { ...game, outcome: outcome.slice(0, 32), screenshot: r.screenshot ? "1" : "0" };
}
