import fs from "node:fs";
import solc from "solc";
import { fileURLToPath } from "node:url";

process.chdir(fileURLToPath(new URL(".", import.meta.url)));
const sources = Object.fromEntries(
  ["RillPay.sol", "TestToken.sol", "TestUpgrade.sol"].map((name) => [
    name,
    { content: fs.readFileSync(name, "utf8") },
  ]),
);
const output = JSON.parse(
  solc.compile(
    JSON.stringify({
      language: "Solidity",
      sources,
      settings: {
        evmVersion: "cancun",
        viaIR: true,
        optimizer: { enabled: true, runs: 200 },
        outputSelection: {
          "*": {
            "": ["ast"],
            "*": [
              "abi",
              "evm.bytecode.object",
              "evm.deployedBytecode.object",
              "evm.deployedBytecode.immutableReferences",
              "storageLayout",
            ],
          },
        },
      },
    }),
    {
      import: (name) => ({
        contents: fs.readFileSync("node_modules/" + name, "utf8"),
      }),
    },
  ),
);
for (const problem of output.errors || [])
  console.error(problem.formattedMessage);
if (output.errors?.some((e) => e.severity === "error")) process.exit(1);
fs.mkdirSync("out", { recursive: true });
// The compiler identifies immutable slots by AST id, which varies across builds.
const names = new Map();
for (const { ast } of Object.values(output.sources)) {
  for (const contract of ast.nodes) {
    for (const node of contract.nodes ?? []) {
      if (node.mutability === "immutable") names.set(node.id, node.name);
    }
  }
}
const release = {};
for (const [name, { evm }] of Object.entries(output.contracts["RillPay.sol"])) {
  const { object, immutableReferences } = evm.deployedBytecode;
  if (!object) continue;
  release[name] = {
    init: "0x" + evm.bytecode.object,
    runtime: "0x" + object,
    slots: Object.entries(immutableReferences).map(([id, refs]) => ({
      name: names.get(Number(id)),
      offsets: refs.map((ref) => ref.start),
    })),
  };
}
const snapshot = JSON.stringify(release, null, 2) + "\n";
fs.writeFileSync("out/release.json", snapshot);
if (
  process.argv.includes("--check-release") &&
  fs.readFileSync("releases/v1.json", "utf8") !== snapshot
)
  throw Error(
    "Review out/release.json and pin a new CLI release before deploying.",
  );
for (const source of Object.keys(sources)) {
  for (const [name, artifact] of Object.entries(output.contracts[source])) {
    fs.writeFileSync(
      "out/" + name + ".json",
      JSON.stringify(artifact, null, 2),
    );
  }
}
