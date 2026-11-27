// Invoke the original project suite and replay the operator-held examples.
const fs = require("node:fs");
const { spawnSync } = require("node:child_process");

function execute(args) {
  const result = spawnSync(process.execPath, args, { stdio: "inherit", timeout: 15000, windowsHide: true });
  if (result.error) console.error(result.error.message);
  return result.status ?? 2;
}

const probe = [
  "--permission", "--allow-fs-read=.", "--allow-fs-read=../before",
  "--allow-fs-read=../anchored-probe.cjs", "--allow-fs-read=../preserved-cases.json",
  "../anchored-probe.cjs",
];
const args = process.argv.slice(2);
if (args.length === 1) {
  process.exitCode = execute([...probe, args[0]]);
} else if (args[0] === "verify" && args.length > 1) {
  const suite = execute(args.slice(1));
  const replay = fs.readFileSync("../preserved-cases.json", "utf8").trim() === "[]" ? 0 : execute(probe);
  process.exitCode = suite || replay;
} else {
  console.error("Expected one JSON array or the registered verify command");
  process.exitCode = 2;
}
