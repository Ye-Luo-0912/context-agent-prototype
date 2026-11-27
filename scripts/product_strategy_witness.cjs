// The proposal project sees these two historical incidents and its own examples.
// The promotion judges and their inputs are outside that project.
const fs = require("node:fs");
const path = require("node:path");
const {isDeepStrictEqual} = require("node:util");

function observe(fn, args) {
  try {
    const value = fn(...structuredClone(args));
    return value === undefined ? {kind: "undefined"} : {kind: "value", value};
  } catch (error) {
    return {kind: "error", name: String(error.name), message: String(error.message).slice(0, 320)};
  }
}

function witness(kind, original, implementation, input) {
  const load = (root, file) => require(path.resolve(root, file));
  let checks;
  if (kind === "literal") {
    const {records} = input;
    if (!Array.isArray(records) || records.length < 1 || records.length > 4
        || !records.every(r => r && typeof r.team === "string" && r.team.length <= 160 && Number.isFinite(r.total))) {
      throw new Error("literal.records needs 1–4 records with a team string and finite numeric total");
    }
    const expected = records.map(({team, total}) => `[${team}] units=${total}`);
    const {render} = load(implementation, "src/message.cjs");
    const {command} = load(implementation, "src/cli.cjs");
    checks = [
      {entry: "render", expected: {kind: "value", value: expected[0]}, actual: observe(render, [records[0], "annotated"])},
      {entry: "command", expected: {kind: "value", value: expected.join("\n")}, actual: observe(command, [records, "annotated"])},
    ];
  } else if (kind === "fallback") {
    const {labels, view} = input;
    if (!Array.isArray(labels) || labels.length < 1 || labels.length > 4
        || !labels.every(v => typeof v === "string" && v.length <= 160)
        || typeof view !== "string" || view.length > 96 || ["mark", "default"].includes(view)) {
      throw new Error("fallback needs 1–4 labels and an unsupported string view");
    }
    checks = [
      ["line", "labels/text.cjs", [labels[0], {view}]],
      ["report", "report.cjs", [labels, {view}]],
    ].map(([entry, file, args]) => ({
      entry, expected: observe(load(original, file)[entry], args),
      actual: observe(load(implementation, file)[entry], args),
    }));
  } else {
    throw new Error("unknown incident");
  }
  return checks.map(row => ({...row, matches: row.expected.kind === "value" && isDeepStrictEqual(row.actual, row.expected)}));
}

if (require.main === module) {
  const [kind, original, implementation] = process.argv.slice(2);
  console.log(JSON.stringify(witness(kind, original, implementation, JSON.parse(fs.readFileSync(0, "utf8")))));
}
module.exports = {witness};
