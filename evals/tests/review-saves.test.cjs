// Exercise the actual studio handlers with controllable network replies.
// No DOM or browser dependency. Only replace boot and the view adapters.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");

function studio() {
  const source = readFileSync(join(__dirname, "../../static/app.js"), "utf8");
  const requests = [];
  const context = {
    localStorage: { getItem: () => null },
    window: {},
    document: { addEventListener() {}, getElementById() { return this; } },
    clearTimeout,
    fetch: (url, opts) => new Promise((resolve, reject) => {
      requests.push({
        url, body: JSON.parse(opts.body), reject,
        answer: (dropped) => resolve({ ok: true, json: async () => ({ dropped }) }),
      });
    }),
  };
  vm.runInNewContext(source.replace(/  boot\(\);\s*\}\)\(\);\s*$/, `
    renderReview = () => {};
    showActionMessage = () => {};
    refetch = async () => {};
    window.test = {
      open(id) {
        resetProjectState();
        projectId = id;
        view = {
          project: { status: "awaiting_review", review_drops: [] },
          candidates: [1, 2, 3].map(rank => ({rank, dropped: false})),
        };
      },
      toggleDropped, postRender,
      kept: () => candidatesKept().map(c => c.rank).join(","),
    };
  })();`), context);
  const app = context.window.test;
  app.open("aaaaaaaaaa");
  return { app, requests };
}

test("rapid changes save the newest complete set and hold off rendering", async () => {
  const { app, requests } = studio();
  const saving = app.toggleDropped(1, true);
  await app.toggleDropped(2, true);
  await app.toggleDropped(1, false);
  await app.postRender([1, 3]);
  assert.equal(requests.length, 1);
  assert.deepEqual(requests[0].body.dropped, [1]);
  requests[0].answer([1]);
  await new Promise(setImmediate);
  assert.equal(app.kept(), "1,3");
  assert.deepEqual(requests[1].body.dropped, [2]);
  requests[1].answer([2]);
  await saving;
  assert.equal(app.kept(), "1,3");
});

test("a late reply cannot update a different project", async () => {
  const { app, requests } = studio();
  const saving = app.toggleDropped(3, true);
  app.open("bbbbbbbbbb");
  requests[0].answer([3]);
  await saving;
  assert.equal(app.kept(), "1,2,3");
});

test("a failed save restores confirmed choices and allows the next edit", async () => {
  const { app, requests } = studio();
  const saving = app.toggleDropped(1, true);
  requests[0].reject(new Error("offline"));
  await saving;
  assert.equal(app.kept(), "1,2,3");
  const next = app.toggleDropped(2, true);
  requests[1].answer([2]);
  await next;
  assert.equal(app.kept(), "1,3");
});
