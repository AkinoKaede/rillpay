import { defineConfig, type ProxyOptions } from "vite";
import react from "@vitejs/plugin-react";
import tailwind from "@tailwindcss/vite";
import { fileURLToPath } from "node:url";
import { apiPort } from "../scripts/local-ports.ts";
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
  plugins: [react(), tailwind()],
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
