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

test("quota resets use relative hours and minutes or a local weekday and time", () => {
  const { context } = loadApp();
  const tuesday = new Date(2026, 0, 6, 18, 22);
  context.weeklyAt = tuesday.getTime() / 1000;
  assert.equal(runInContext("resetText({ window_minutes: 300, resets_at: 8040 }, 0)", context),
    "resets in 2h 14m");
  assert.equal(runInContext("resetText({ window_minutes: 10080, resets_at: weeklyAt }, 0)", context),
    "resets Tue 18:22");
  assert.equal(runInContext("resetText({ window_minutes: 300, resets_at: 100 }, 100001)", context), "");
  assert.equal(runInContext("resetText({ window_minutes: 10080, resets_at: 100 }, 100000)", context), "");
  assert.equal(runInContext("resetText({ window_minutes: 300, resets_at: null }, 0)", context), "");
});

test("provider limits supplement Claude budgets and refresh reset labels without replacing widgets", () => {
  const { context, widgets } = loadApp();
  const usage = { today: 25, month: 40, week: Array(7).fill(25) };
  context.state = {
    widgets: [
      { ...usage, label: "claude", daily_budget: 100 },
      { ...usage, label: "codex" },
    ],
    rates: [
      { provider: "claude", window_minutes: 300, used_percent: 12, resets_at: 8040 },
      { provider: "claude", window_minutes: 10080, used_percent: 21, resets_at: null },
      { window_minutes: 300, used_percent: 54, resets_at: 3600 },
    ],
  };
  runInContext("widgets(state, 0)", context);
  const [claude, codex] = widgets.children;
  const quotaBlocks = article => article.children.find(child => child.className === "limits").children;
  assert.deepEqual(quotaBlocks(claude).map(quota => quota.children[0].children[0].textContent),
    ["daily tokens", "5-hour limit", "weekly limit"]);
  assert.equal(quotaBlocks(codex).length, 1);
  const label = quotaBlocks(claude)[1].children[2];
  assert.equal(label.textContent, "resets in 2h 14m");
  assert.equal(quotaBlocks(claude)[2].children.length, 2);
  runInContext("widgets(state, 60000)", context);
  assert.equal(widgets.children[0], claude);
  assert.equal(label.textContent, "resets in 2h 13m");
  runInContext("widgets(state, 8040000)", context);
  assert.equal(widgets.children[0], claude);
  assert.equal(label.hidden, true);
  assert.equal(label.textContent, "");
});

test("reordering existing cards preserves their nodes, motion, selection, and scroll", () => {
  const { context } = loadApp({ mobile: true });
  const first = { id: "first", machine: "dev-node", name: "Alpha", origin: "claude", status: "working" };
  const second = { id: "second", machine: "dev-node", name: "Beta", origin: "codex", status: "idle" };
  const makeCard = () => {
    const card = new Element("button");
    card.classList = { toggle: (key, value) => { card[key] = value; } };
    card.querySelector = () => new Element("span");
    return card;
  };
  const a = makeCard();
  const b = makeCard();
  a.dataset.state = "working";
  b.dataset.state = "idle";
  b.animation = { currentTime: 42 };
  const window = { scrollY: 420, scrollTo({ top }) { this.scrollY = top; } };
  Object.assign(context, { first, second, a, b, window });
  const grid = runInContext("cards", context);
  grid.children = [a, b];
  Object.defineProperty(grid, "firstElementChild", { get: () => grid.children[0] ?? null });
  for (const card of grid.children) {
    Object.defineProperty(card, "nextElementSibling", {
      get: () => grid.children[grid.children.indexOf(card) + 1] ?? null,
    });
  }
  grid.insertBefore = () => assert.fail("reordering must not detach existing nodes");
  let moves = 0;
  grid.moveBefore = (card, next) => {
    moves++;
    grid.children.splice(grid.children.indexOf(card), 1);
    grid.children.splice(grid.children.indexOf(next), 0, card);
    window.scrollY = 380;
  };
  runInContext("nodes.set(identity(first), a); nodes.set(identity(second), b); selected = identity(second); opened = true", context);
  runInContext("updateCards([second, first]); updateCards([second, first])", context);
  assert.equal(moves, 1);
  assert.equal(grid.children[0], b);
  assert.equal(grid.children[1], a);
  assert.equal(b.animation.currentTime, 42);
  assert.equal(b["aria-pressed"], "true");
  assert.equal(window.scrollY, 420);
});

test("without moveBefore, cards are reordered in the DOM only when their position changed", () => {
  const { context } = loadApp();
  const agents = ["a", "b", "c"].map(id => ({ id, machine: "dev-node", name: id, origin: "claude", status: "idle" }));
  const makeCard = () => {
    const card = new Element("button");
    card.classList = { toggle: () => {} };
    card.querySelector = () => new Element("span");
    card.style = {};
    return card;
  };
  const [a, b, c] = [makeCard(), makeCard(), makeCard()];
  Object.assign(context, { agents, a, b, c });
  const grid = runInContext("cards", context);
  grid.children = [a, b, c];
  Object.defineProperty(grid, "firstElementChild", { get: () => grid.children[0] ?? null });
  for (const card of [a, b, c]) {
    Object.defineProperty(card, "nextElementSibling", {
      get: () => grid.children[grid.children.indexOf(card) + 1] ?? null,
    });
  }
  let inserts = 0;
  grid.insertBefore = (card, next) => {
    inserts++;
    grid.children.splice(grid.children.indexOf(card), 1);
    grid.children.splice(next ? grid.children.indexOf(next) : grid.children.length, 0, card);
  };
  grid.moveBefore = undefined;
  runInContext("agents.forEach((agent, i) => nodes.set(identity(agent), [a, b, c][i]))", context);
  runInContext("updateCards(agents)", context);
  assert.equal(inserts, 0);
  context.agents = [agents[2], agents[0], agents[1]];
  runInContext("updateCards(agents)", context);
  assert.deepEqual(grid.children, [c, a, b]);
  assert.equal(inserts, 1);
  runInContext("updateCards(agents)", context);
  assert.equal(inserts, 1);
  assert.ok([a, b, c].every(card => card.style.order === undefined));
});
