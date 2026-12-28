import { cloudflareTest, readD1Migrations } from "@cloudflare/vitest-plugin";
import { defineConfig } from "vitest/config";

export default defineConfig(async () => ({
  plugins: [
    cloudflareTest({
      wrangler: { configPath: "./wrangler.jsonc" },
      miniflare: {
        bindings: {
          TEST_MIGRATIONS: await readD1Migrations("./migrations"),
          ADMIN_TOKEN: "test-admin-token-" + "0123456789abcdef0123456789",
          SOURCE_TAG_SECRET: "test-source-secret-" + "0123456789abcdef0123456789",
        },
      },
    }),
  ],
  // On a busy machine some tests need more than the default 5 seconds.
  test: { setupFiles: ["./test/setup.ts"], testTimeout: 30_000 },
}));
