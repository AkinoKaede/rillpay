import { createServer } from "node:net";
import catalog from "../resources/devnets.json" with { type: "json" };

// Keep the launcher, Vite, contract tools and browser tests on the same ports.
const offset = Number(process.env.RILLPAY_TEST_PORT_OFFSET ?? 0);
export const webPort = 5173 + offset;
export const apiPort = 17890 + offset;
export const redisPort = 16379 + offset;
export const origin = `http://localhost:${webPort}`;
export const devnets = catalog.map((network) => ({
  ...network,
  port: network.port + offset,
}));

if (import.meta.main) {
  // Fail before deploying to an Anvil process belonging to another checkout.
  const release = process.argv.includes("--release");
  const ports = [redisPort, ...devnets.map((network) => network.port)];
  if (!release) ports.push(apiPort);
  async function check(port: number, host: string) {
    const server = createServer();
    await new Promise<void>((resolve, reject) => {
      server.once("error", reject);
      server.listen(port, host, () => server.close(() => resolve()));
    });
  }
  await check(webPort, release ? "127.0.0.1" : "localhost");
  for (const port of ports) await check(port, "127.0.0.1");

  console.log(webPort, release ? webPort : apiPort, redisPort);
  for (const network of devnets) {
    console.log(network.id, network.port, network.state, network.manifest);
  }
}
