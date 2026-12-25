import { defineConfig } from "@playwright/test";
import { origin } from "../scripts/local-ports.ts";

export default defineConfig({
  testDir: "tests",
  timeout: 60000,
  use: {
    baseURL: origin,
    locale: "en-US",
    launchOptions: {
      executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH,
    },
  },
});
