// This operator-installed entry point runs only the bounded read-only probe.
const fs = require("node:fs");
const path = require("node:path");
const key = entry => JSON.stringify([entry.module, entry.export, entry.args]);
const retained = new Set(JSON.parse(fs.readFileSync(path.join(__dirname, "preserved-cases.json"), "utf8")).map(key));
const cases = JSON.parse(process.argv[1]).map(({label, ...entry}) => {
  entry.module = entry.module.replace(/^\.\//, "");
  if (entry.mode === "preserve") delete entry.expected;
  return entry;
});
const admitted = cases.filter(entry => entry.mode !== "preserve" || retained.has(key(entry)));
for (const entry of cases) {
  if (entry.mode === "preserve" && !retained.has(key(entry))) {
    console.log("UNREGISTERED PRESERVATION " + entry.export + " " + JSON.stringify(entry.args).slice(0, 160));
  }
}
if (admitted.length !== cases.length) {
  console.log("Use a valid invocation of behavior the request keeps. For changed behavior use change or observe.");
}
process.argv.splice(1, 1, __filename, JSON.stringify(admitted));
process.chdir(path.join(__dirname, "source"));
require("./anchored-verify.cjs");
if (admitted.length !== cases.length) process.exitCode ||= 2;
