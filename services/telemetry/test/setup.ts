import { applyD1Migrations, env } from "cloudflare:test";
import { vi } from "vitest";

await applyD1Migrations(env.DB, env.TEST_MIGRATIONS);
// Tests stay offline: Steam name lookups fail and fall back.
vi.stubGlobal("fetch", async () => new Response("offline", { status: 503 }));
