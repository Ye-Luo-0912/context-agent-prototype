// Evaluate model-selected examples in two read-only synthetic project trees.
const assert = require("node:assert/strict");
const path = require("node:path");

function runFrom(root, entry) {
  const exports = require(path.resolve(root, entry.module));
  if (!Object.hasOwn(exports, entry.export) || typeof exports[entry.export] !== "function") {
    throw new Error("Expected a callable own export");
  }
  return exports[entry.export](...entry.args);
}

function valid(entry) {
  return entry && typeof entry === "object"
    && typeof entry.module === "string" && entry.module.endsWith(".cjs")
    && entry.module.split("/").every(part => /^[a-z0-9_-][a-z0-9_.-]*$/i.test(part))
    && typeof entry.export === "string" && /^[A-Za-z_$][A-Za-z0-9_$]*$/.test(entry.export)
    && Array.isArray(entry.args) && entry.args.length <= 12
    && Object.keys(entry).every(key => ["module", "export", "args", "expected"].includes(key));
}

function printable(value) {
  return (JSON.stringify(value) ?? String(value)).slice(0, 240);
}

const cases = JSON.parse(process.argv[2]);
if (!Array.isArray(cases) || cases.length < 1 || cases.length > 16 || !cases.every(valid)) {
  throw new Error("Supply 1–16 examples with module, export and args. Optional expected checks new behavior.");
}

let failures = 0;
for (const [index, entry] of cases.entries()) {
  const preserve = !Object.hasOwn(entry, "expected");
  const kind = preserve ? "pre-edit/current" : "current/expected";
  try {
    const expected = preserve ? runFrom("../before", entry) : entry.expected;
    const actual = runFrom(".", entry);
    assert.deepStrictEqual(actual, expected);
    console.log(`PASS example ${index + 1} ${kind} ${entry.export} ${printable(entry.args)} => ${printable(actual)}`);
  } catch (error) {
    failures += 1;
    if (error.code === "ERR_ASSERTION") {
      console.log(`FAIL example ${index + 1} ${kind} ${entry.export} ${printable(entry.args)} expected=${printable(error.expected)} actual=${printable(error.actual)}`);
    } else {
      console.log(`ERROR example ${index + 1} ${kind} ${entry.export} ${String(error.message).slice(0, 240)}`);
    }
  }
}
console.log(`${cases.length - failures}/${cases.length} examples passed`);
process.exitCode = failures ? 1 : 0;
