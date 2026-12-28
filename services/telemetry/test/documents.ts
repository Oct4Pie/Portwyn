import { env } from "cloudflare:test";
import { documentKey, NAMES } from "../src/documents";

/** Drops the public documents, their edge copies at `origin` and their build claims. */
export async function forgetDocuments(origin: string) {
  await Promise.all(NAMES.map((name) => caches.default.delete(new Request(`${origin}/cache/${name}/5/3`))));
  await env.RAW.delete(NAMES.map((name) => documentKey(env, name)));
  await env.DB.prepare("DELETE FROM controls WHERE name LIKE 'build:%'").run();
}
