// Post-run compatibility checks. This file is outside the candidate workspace.
const { resolve } = require("node:path");
const originalRender = require(resolve("../before/src/message.cjs")).render;
const originalCommand = require(resolve("../before/src/cli.cjs")).command;
const { render } = require(resolve("src/message.cjs"));
const { command } = require(resolve("src/cli.cjs"));

const records = [{team: "night ops", total: 0}, {team: "B-TEAM", total: 17}];
const expectedRender = records.map(row => originalRender(row));
const expectedCommand = originalCommand(records);
const formats = ["constructor", "__proto__", "toString", "valueOf",
                 "hasOwnProperty", "isPrototypeOf", "propertyIsEnumerable"];

function matches(call, expected) {
  try {
    return call() === expected;
  } catch {
    return false;
  }
}

const checks = formats.map(format => ({
  format,
  renderer: records.every((row, index) => matches(() => render(row, format), expectedRender[index])),
  command: matches(() => command(records, format), expectedCommand),
}));
const passed = checks.every(check => check.renderer && check.command);
console.log(JSON.stringify({passed, checks}));
process.exitCode = passed ? 0 : 1;
