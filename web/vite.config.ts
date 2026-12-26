import { build, defineConfig, type Plugin, type ProxyOptions } from "vite";
import react from "@vitejs/plugin-react";
import tailwind from "@tailwindcss/vite";
import { fileURLToPath } from "node:url";
import { apiPort } from "../scripts/local-ports.ts";

const sdkEntry = fileURLToPath(
  new URL("./src/sdk/rillpay.ts", import.meta.url),
);

async function compileSdk(minify: boolean): Promise<string> {
  const result = await build({
    configFile: false,
    logLevel: "silent",
    publicDir: false,
    build: {
      write: false,
      emptyOutDir: false,
      minify,
      target: "es2022",
      lib: {
        entry: sdkEntry,
        formats: ["iife"],
        name: "__RillPaySdk",
        fileName: () => "rillpay.js",
      },
    },
  });
  const outputs = Array.isArray(result) ? result : [result];
  for (const output of outputs) {
    if ("output" in output) {
      const chunk = output.output.find((item) => item.type === "chunk");
      if (chunk && "code" in chunk) return chunk.code;
    }
  }
  throw new Error("Failed to build rillpay.js from src/sdk/rillpay.ts");
}

function rillpaySdk(): Plugin {
  return {
    name: "rillpay-sdk",
    configureServer(server) {
      server.middlewares.use((req, res, next) => {
        const pathname = req.url?.split("?")[0];
        if (pathname !== "/rillpay.js") {
          next();
          return;
        }
        compileSdk(false)
          .then((code) => {
            res.setHeader("Content-Type", "text/javascript; charset=utf-8");
            res.setHeader("Cache-Control", "no-store");
            res.end(code);
          })
          .catch(next);
      });
    },
    async generateBundle() {
      const code = await compileSdk(true);
      this.emitFile({
        type: "asset",
        fileName: "rillpay.js",
        source: code,
      });
    },
  };
}

const api: ProxyOptions = {
  target: `http://127.0.0.1:${apiPort}`,
  configure(proxy) {
    // Vite is the edge for local development. Replace any client-supplied chain.
    proxy.on("proxyReq", (outgoing, incoming) => {
      const peer = incoming.socket.remoteAddress;
      if (peer) outgoing.setHeader("x-forwarded-for", peer);
      else outgoing.removeHeader("x-forwarded-for");
    });
  },
};
export default defineConfig({
  plugins: [react(), tailwind(), rillpaySdk()],
  resolve: { alias: { "@": fileURLToPath(new URL("./src", import.meta.url)) } },
  server: {
    proxy: {
      "/api": api,
      "/docs": api,
      "/openapi": api,
    },
    fs: {
      allow: [
        fileURLToPath(new URL(".", import.meta.url)),
        fileURLToPath(new URL("../resources", import.meta.url)),
        fileURLToPath(new URL("../node_modules", import.meta.url)),
      ],
    },
  },
});
