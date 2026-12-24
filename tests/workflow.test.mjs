// The build makes the exe that people run: what it may do and whose code it uses is checked here, as text.
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { test } from "node:test";

const dir = new URL("../.github/workflows/", import.meta.url);
// git on Windows checks files out with CRLF
const files = readdirSync(dir).map((name) => ({ name, text: readFileSync(new URL(name, dir), "utf8").replaceAll("\r\n", "\n") }));

test("every action is pinned to a commit", () => {
  const uses = files.flatMap((f) => [...f.text.matchAll(/^[ -]*uses:\s*(.*)$/gm)].map((m) => m[1]));
  assert.ok(uses.length >= 6);
  for (const u of uses) assert.match(u, /^[\w.-]+\/[\w./-]+@[0-9a-f]{40} # v\d+\.\d+\.\d+$/);
});

test("only the job that publishes may write, and it runs no code of ours", () => {
  for (const { name, text } of files) {
    const [head, jobs] = text.split(/^jobs:$/m);
    assert.match(head, /^permissions:\n  contents: read$/m, name);
    for (const job of jobs.split(/^(?=  [\w-]+:$)/m).filter((j) => /: write/.test(j))) {
      assert.match(job, /^  publish:/);
      assert.match(job, /if: startsWith\(github\.ref, 'refs\/tags\/v'\)/);
      assert.doesNotMatch(job, /\brun:|checkout/);
    }
  }
});

test("the build does not leave the repository token on the disk", () => {
  for (const { text } of files) assert.equal(text.match(/actions\/checkout@/g)?.length, text.match(/persist-credentials: false/g)?.length);
});
