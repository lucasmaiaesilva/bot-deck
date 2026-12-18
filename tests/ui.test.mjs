import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { createContext, runInContext } from "node:vm";

const app = readFileSync(new URL("../ui/app.js", import.meta.url), "utf8");

class Element {
  children = [];
  dataset = {};
  textContent = "";

  constructor(tag) {
    this.tag = tag;
  }

  append(...children) {
    this.children.push(...children);
  }

  replaceChildren(...children) {
    this.children = children;
  }

  setAttribute(name, value) {
    this[name] = value;
  }

  addEventListener() {}

  set innerHTML(_value) {
    assert.fail("Snapshot text must be inserted as text nodes");
  }
}

function loadApp({ mobile = false } = {}) {
  const widgets = new Element("section");
  const sprite = { content: { cloneNode: () => new Element("fragment") } };
  const document = {
    createElement: tag => new Element(tag),
    createTextNode: text => ({ textContent: text }),
    querySelector: selector => {
      if (selector === "#widgets") return widgets;
      if (selector === "#sprite") return sprite;
      return new Element("div");
    },
  };
  const context = createContext({
    document,
    matchMedia: () => ({ matches: mobile, addEventListener() {} }),
    URLSearchParams,
    AbortSignal,
    fetch: () => new Promise(() => {}),
  });
  runInContext(app, context);
  return { context, widgets };
}

test("received text is assigned literally through both renderer text helpers", () => {
  const { context } = loadApp();
  const input = '<img src="x" onerror="example()"> & "quoted"';
  const node = new Element("span");
  Object.assign(context, { input, node });
  assert.equal(runInContext('element("span", "", input).textContent', context), input);
  runInContext("write(node, input)", context);
  assert.equal(node.textContent, input);
  assert.equal(node.children.length, 0);
});

test("context percentage requires a positive window", () => {
  const { context } = loadApp();
  assert.equal(runInContext("percent(16000, 64000)", context), 25);
  assert.equal(runInContext("percent(16000, null)", context), null);
  assert.equal(runInContext("percent(null, 64000)", context), null);
});

test("spend bars stay hidden when budgets are unset despite known usage", () => {
  const { context, widgets } = loadApp();
  const usage = { label: "overall", today: 25, month: 40, week: Array(7).fill(25) };
  context.state = { widgets: [{ ...usage, daily_budget: null, monthly_budget: null }], rates: [] };
  runInContext("widgets(state)", context);
  const limits = () => widgets.children[0].children.find(child => child.className === "limits");
  assert.equal(limits(), undefined);

  context.state.widgets[0].daily_budget = 100;
  runInContext("widgets(state)", context);
  assert.equal(limits().children.length, 1);
  const progress = limits().children[0].children.find(child => child.tag === "progress");
  assert.equal(progress.value, 25);
});

test("card accessibility label combines name, origin, machine, status, and context", () => {
  const { context } = loadApp();
  context.agent = { name: "Fern", origin: "claude", machine: "dev-node",
    status: "blocked", context: 16, window: 64 };
  assert.equal(runInContext("cardName(agent)", context),
    "Fern, claude, dev-node, waiting for you, 25% context");
  assert.equal(runInContext("waitingLabel(1)", context), " · 1 waiting for you");
  const stylesheet = readFileSync(new URL("../ui/app.css", import.meta.url), "utf8");
  assert.doesNotMatch(stylesheet, /#waiting[^{}]*\{[^}]*display\s*:\s*none/);
  assert.doesNotMatch(stylesheet, /\[data-state="(?:stale|unknown)"\]\s*\{[^}]*opacity/);
});

test("week gaps are explicitly labeled and measured zero still uses a progress element", () => {
  const { context, widgets } = loadApp();
  context.state = { widgets: [{ label: "claude", today: 0, month: 0,
    week: [null, null, null, null, null, null, 0],
    daily_budget: 100, monthly_budget: 100 }], rates: [] };
  runInContext("widgets(state)", context);
  const article = widgets.children[0];
  const spark = article.children[2].children[0];
  assert.equal(spark.children[0]["aria-label"], "6 days ago: no data");
  assert.equal(spark.children[0].className, "spark-gap");
  assert.equal(spark.children[6].tag, "progress");
  assert.equal(spark.children[6].value, 0);
  const limits = article.children[3];
  assert.equal(limits.children[0].children[0].children[0].textContent, "daily tokens");
  assert.equal(limits.children[1].children[0].children[0].textContent, "monthly tokens");
});

test("detail fetches only the selected card and ignores out-of-order replies", async () => {
  const { context } = loadApp({ mobile: true });
  const first = { id: "first", machine: "dev-node" };
  const second = { id: "second", machine: "dev-node" };
  const pending = [];
  Object.assign(context, {
    first, second, updates: [],
    fetch: url => new Promise(resolve => pending.push({ url, resolve })),
  });
  runInContext("lastState = { agents: [first, second] }; selected = identity(first); renderDetail = () => updates.push(lastDetail);", context);
  await runInContext("refreshDetail()", context);
  assert.equal(pending.length, 0);

  const requestFirst = runInContext("opened = true; refreshDetail()", context);
  const requestSecond = runInContext("selected = identity(second); refreshDetail()", context);
  assert.deepEqual(pending.map(({ url }) => url), [
    "api/agent?machine=dev-node&id=first",
    "api/agent?machine=dev-node&id=second",
  ]);
  const respond = (index, agent) => pending[index].resolve({ ok: true, json: async () => agent });
  respond(1, second);
  await requestSecond;
  respond(0, first);
  await requestFirst;
  assert.deepEqual(context.updates, [second]);

  const dismissed = runInContext("refreshDetail()", context);
  runInContext("opened = false", context);
  respond(2, { ...second, name: "stale response" });
  await dismissed;
  assert.deepEqual(context.updates, [second]);
});
