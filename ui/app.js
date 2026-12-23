"use strict";

const $ = (selector, root = document) => root.querySelector(selector);
const cards = $("#cards");
const detail = $("#detail");
const connection = $("#connection");
const random = $("#random");
const lookError = $("#look-error");
const mobile = matchMedia("(max-width:760px)");
const nodes = new Map();
const sprites = new WeakMap();
const svgNamespace = "http://www.w3.org/2000/svg";
const states = { working: "working", blocked: "waiting for you", idle: "idle", done: "done", stale: "stale", unknown: "unknown" };
const compact = new Intl.NumberFormat("en", { notation: "compact", maximumFractionDigits: 1 });
const weeklyReset = new Intl.DateTimeFormat("en", {
  weekday: "short", hour: "2-digit", minute: "2-digit", hourCycle: "h23",
});
const money = new Intl.NumberFormat("en-US", { style: "currency", currency: "USD" });
const format = value => value == null ? "—" : compact.format(value).toLowerCase();
const identity = agent => JSON.stringify([agent.machine, agent.id]);
const percent = (value, max) => value != null && max > 0 ? 100 * value / max : null;
let selected;
let opened = false;
let lastState;
let detailSignature;
let lastDetail;
let detailRequest = 0;
let lookRevision = 0;
let widgetSignature;
let resetLabels = [];

function element(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text != null) node.textContent = text;
  return node;
}

function write(node, value) {
  if (node.textContent !== value) node.textContent = value;
}

function svgElement(tag, attributes) {
  const node = document.createElementNS(svgNamespace, tag);
  for (const [name, value] of Object.entries(attributes)) node.setAttribute(name, value);
  return node;
}

function layer(className, cells) {
  const group = svgElement("g", { class: className });
  for (const { x, y, w, h, c } of cells) {
    group.append(svgElement("rect", { x, y, width: w, height: h, fill: c }));
  }
  return group;
}

function sprite(container, agent) {
  const { look = 0, act = "rest" } = agent;
  const low = percent(agent.context, agent.window) >= 85;
  const signature = JSON.stringify([look, act, low]);
  if (sprites.get(container) === signature) return;
  const { base, eyes, one, two, marks, charge } = Bots.draw(look, act, low);
  const wrapper = element("span", "sprite");
  wrapper.dataset.act = act;
  wrapper.setAttribute("aria-hidden", "true");
  const svg = svgElement("svg", { viewBox: "0 0 11 9", width: 66, height: 54,
    overflow: "visible", "shape-rendering": "crispEdges" });
  const robot = layer("robot", base);
  robot.append(layer("eyes", eyes));
  svg.append(robot, layer("one", one), layer("two", two), layer("marks", marks), layer("charge", charge));
  wrapper.append(svg);
  if (act === "sleep") {
    const zzz = element("span", "zzz", "z");
    zzz.append(element("span", "z2", "z"), element("span", "z3", "z"));
    wrapper.append(zzz);
  }
  container.replaceChildren(wrapper);
  sprites.set(container, signature);
}

function bar(node, value, label) {
  node.hidden = value == null;
  if (value == null) return;
  node.value = Math.max(0, Math.min(100, value));
  node.setAttribute("aria-label", label);
}

function showDetail(agent) {
  detail.hidden = !agent;
  document.body.classList.toggle("detail-open", Boolean(agent && opened));
  if (!agent) return;
  const signature = JSON.stringify(agent);
  if (detailSignature === signature) return;
  detailSignature = signature;
  detail.dataset.state = agent.status;
  sprite($(".stage-sprite", detail), agent);
  random.setAttribute("aria-label", "Draw another look for " + agent.name);
  write($(".badge", detail), states[agent.status]);
  write($("h2", detail), agent.name);
  const origin = $(".identity strong", detail);
  write(origin, agent.origin);
  origin.dataset.origin = agent.origin;
  write($(".identity .metadata span", detail), agent.project ? " · " + agent.project : "");

  const data = $(".detail-data");
  const parts = [];
  if (agent.doing) {
    const doing = element("div", "doing");
    doing.append(element("div", "label", "doing now"), element("strong", "", agent.doing));
    parts.push(doing);
  }
  if (agent.context != null) {
    const context = element("div");
    const used = percent(agent.context, agent.window);
    const label = used == null
      ? "context · " + format(agent.context)
      : "context " + Math.round(used) + "% · " + format(agent.context) + " / " + format(agent.window);
    const progress = element("progress");
    progress.max = 100;
    bar(progress, used, label);
    context.append(element("div", "label", label), progress);
    parts.push(context);
  }
  const stats = element("div", "stats");
  for (const [label, value] of [
    ["tokens out", agent.output == null ? null : format(agent.output)],
    ["cache read", agent.cache_read == null ? null : format(agent.cache_read)],
    ["est. cost", agent.cost == null ? null : money.format(agent.cost)],
    ["turns", agent.turns == null ? null : format(agent.turns)],
  ]) {
    if (value != null) stats.append(metric(label, value));
  }
  if (stats.children.length) parts.push(stats);
  if (agent.prompt) {
    const prompt = element("div", "prompt");
    prompt.append(element("div", "label", "last prompt"), element("p", "", agent.prompt));
    parts.push(prompt);
  }
  parts.push(element("div", "detail-footer", [agent.model, agent.project, agent.machine].filter(Boolean).join(" · ")));
  data.replaceChildren(...parts);
}

function metric(label, value) {
  const block = element("div", "metric");
  block.append(element("div", "label", label), element("strong", "", value));
  return block;
}

function updateCards(agents) {
  const scrollTop = mobile.matches ? window.scrollY : null;
  const current = new Set(agents.map(identity));
  for (const [key, node] of nodes) {
    if (!current.has(key)) {
      node.remove();
      nodes.delete(key);
    }
  }
  // moveBefore preserves animations and focus; without it insertBefore is the fallback.
  const canMove = typeof cards.moveBefore === "function";
  let next = cards.firstElementChild;
  for (const agent of agents) {
    const key = identity(agent);
    let node = nodes.get(key);
    const existing = Boolean(node);
    if (!node) {
      node = $("#card").content.firstElementChild.cloneNode(true);
      node.addEventListener("click", () => {
        if (selected !== key) showLookError("");
        selected = key;
        opened = mobile.matches;
        render(lastState);
        if (opened) $("#back").focus();
        void refreshDetail();
      });
      nodes.set(key, node);
    }
    // Real DOM order keeps tab order equal to visual order. Nodes are touched only when their position changed.
    if (node === next) next = next.nextElementSibling;
    else if (existing && canMove) cards.moveBefore(node, next);
    else cards.insertBefore(node, next);
    if (node.dataset.state !== agent.status) node.dataset.state = agent.status;
    sprite($(".card-sprite", node), agent);
    node.classList.toggle("selected", key === selected);
    node.setAttribute("aria-pressed", String(key === selected && (!mobile.matches || opened)));
    write($(".tag", node), agent.status === "working" ? ">_" : agent.status === "blocked" ? "!" : "");
    write($(".name", node), agent.name);
    const origin = $(".origin", node);
    origin.dataset.origin = agent.origin;
    write(origin, agent.origin);
    write($(".machine", node), " · " + agent.machine);
    const used = percent(agent.context, agent.window);
    const status = states[agent.status];
    node.setAttribute("aria-label", cardName(agent));
    const label = status + (used == null || agent.status === "blocked" ? "" : " · " + Math.round(used) + "% ctx");
    write($(".status", node), label);
    bar($(".context", node), used, "Context " + Math.round(used) + "%");
  }
  if (scrollTop != null && window.scrollY !== scrollTop) window.scrollTo({ top: scrollTop, behavior: "instant" });
}

function cardName(agent) {
  const used = percent(agent.context, agent.window);
  return [agent.name, agent.origin, agent.machine, states[agent.status],
    used == null ? null : Math.round(used) + "% context"].filter(Boolean).join(", ");
}

function waitingLabel(blocked) {
  return blocked ? " · " + blocked + " waiting for you" : "";
}

function limit(title, value, description) {
  const block = element("div", "limit");
  const label = element("div", "label");
  label.append(element("span", "", title), element("span", "", description));
  const progress = element("progress");
  progress.max = 100;
  bar(progress, value, title + " " + description);
  block.append(label, progress);
  return block;
}

function resetText(rate, now) {
  if (!Number.isFinite(rate.resets_at)) return "";
  const reset = new Date(rate.resets_at * 1000);
  const delta = reset.getTime() - now;
  if (!Number.isFinite(delta) || delta <= 0) return "";
  if (rate.window_minutes === 300) {
    const minutes = Math.ceil(delta / 60000);
    const hours = Math.floor(minutes / 60);
    return "resets in " + (hours ? hours + "h " : "") + (minutes % 60) + "m";
  }
  const parts = Object.fromEntries(weeklyReset.formatToParts(reset).map(({ type, value }) => [type, value]));
  return "resets " + parts.weekday + " " + parts.hour + ":" + parts.minute;
}

function updateResetLabels(now = Date.now()) {
  for (const { label, rate } of resetLabels) {
    const text = resetText(rate, now);
    write(label, text);
    label.hidden = !text;
  }
}

function widgets(state, now = Date.now()) {
  const signature = JSON.stringify([state.widgets, state.rates]);
  if (signature === widgetSignature) {
    updateResetLabels(now);
    return;
  }
  widgetSignature = signature;
  resetLabels = [];
  const blocks = state.widgets.map(widget => {
    const block = element("article", "widget " + widget.label);
    const name = element("h3");
    name.append(element("span", "swatch"), document.createTextNode(widget.label));
    const stats = element("div", "stats");
    stats.append(metric("today", format(widget.today)), metric("this month", format(widget.month)));
    block.append(name, stats);
    const graph = element("div");
    const spark = element("div", "spark");
    const high = Math.max(1, ...widget.week.map(value => value ?? 0));
    for (const [index, value] of widget.week.entries()) {
      const day = index === 6 ? "Today" : (6 - index) + " days ago";
      if (value == null) {
        const gap = element("span", "spark-gap");
        gap.title = day + ": no data";
        gap.setAttribute("role", "img");
        gap.setAttribute("aria-label", gap.title);
        spark.append(gap);
        continue;
      }
      const column = element("progress", index === 6 ? "today" : "");
      column.max = 100;
      bar(column, 100 * value / high, day + ": " + format(value));
      column.title = day + ": " + format(value);
      spark.append(column);
    }
    graph.append(spark, element("div", "label", "last 7 days"));
    block.append(graph);
    const limits = element("div", "limits");
    if (widget.label !== "codex") {
      for (const [title, value, budget] of [
        ["daily tokens", widget.today, widget.daily_budget],
        ["monthly tokens", widget.month, widget.monthly_budget],
      ]) {
        const used = percent(value, budget);
        if (used != null) limits.append(limit(title, used, Math.round(used) + "% · " + format(value) + " / " + format(budget)));
      }
    }
    for (const rate of state.rates) {
      if ((rate.provider ?? "codex") !== widget.label) continue;
      const title = rate.window_minutes === 300 ? "5-hour limit" : "weekly limit";
      const quota = limit(title, rate.used_percent, Number(rate.used_percent.toFixed(1)) + "%");
      if (Number.isFinite(rate.resets_at)) {
        const label = element("div", "limit-reset");
        resetLabels.push({ label, rate });
        quota.append(label);
      }
      limits.append(quota);
    }
    if (limits.children.length) block.append(limits);
    return block;
  });
  $("#widgets").replaceChildren(...blocks);
  updateResetLabels(now);
}

function render(state) {
  const agents = state.agents;
  if (!agents.some(agent => identity(agent) === selected)) {
    const initial = (state.demo && agents.find(agent => agent.id === "pixel")) || agents[0];
    selected = initial && identity(initial);
    opened = false;
  }
  const working = agents.filter(agent => agent.status === "working").length;
  const blocked = agents.filter(agent => agent.status === "blocked").length;
  write($("#summary strong"), working + " working");
  write($("#waiting"), waitingLabel(blocked));
  write($("#total"), " · " + agents.length + " total");
  $("#empty").hidden = agents.length !== 0;
  updateCards(agents);
  renderDetail();
  widgets(state);
}

function renderDetail() {
  const card = lastState?.agents.find(agent => identity(agent) === selected);
  if (!card || (mobile.matches && !opened)) {
    showDetail(null);
    return;
  }
  showDetail(lastDetail && identity(lastDetail) === selected ? { ...lastDetail, ...card } : card);
}

async function refreshDetail() {
  const card = lastState?.agents.find(agent => identity(agent) === selected);
  if (!card || (mobile.matches && !opened)) return;
  const attempt = ++detailRequest;
  const query = new URLSearchParams({ machine: card.machine, id: card.id });
  try {
    const response = await fetch("api/agent?" + query, { cache: "no-store", signal: AbortSignal.timeout(8000) });
    const agent = response.ok ? await response.json() : null;
    if (attempt === detailRequest && selected === identity(card) && (!mobile.matches || opened)
        && (!agent || identity(agent) === selected)) {
      lastDetail = agent;
      renderDetail();
    }
  } catch {
    // The card summary stays visible while the detail endpoint is unavailable.
  }
}

function showLookError(message) {
  write(lookError, message);
  lookError.hidden = !message;
  if (message) {
    write(connection, message);
    connection.dataset.error = "";
  } else {
    if (connection.hasAttribute("data-error")) write(connection, "");
    connection.removeAttribute("data-error");
  }
}

async function redraw() {
  const key = selected;
  const card = lastState?.agents.find(agent => identity(agent) === key);
  if (!card || random.disabled) return;
  random.disabled = true;
  showLookError("");
  const query = new URLSearchParams({ machine: card.machine, id: card.id });
  try {
    const response = await fetch("api/look?" + query, {
      method: "POST", headers: { "X-Bot-Deck": "1" }, signal: AbortSignal.timeout(8000),
    });
    if (!response.ok) throw new Error("Look unavailable");
    const { look } = await response.json();
    lookRevision++;
    const current = lastState.agents.find(agent => identity(agent) === key);
    if (current) {
      current.look = look;
      sprite($(".card-sprite", nodes.get(key)), current);
      if (selected === key) renderDetail();
    }
  } catch {
    if (selected === key && (!mobile.matches || opened)) showLookError("could not draw another look");
  } finally {
    random.disabled = false;
  }
}

random.addEventListener("click", redraw);
$("#back").addEventListener("click", () => {
  opened = false;
  render(lastState);
  nodes.get(selected)?.focus();
});
mobile.addEventListener("change", () => {
  opened = false;
  if (lastState) {
    render(lastState);
    void refreshDetail();
  }
});

async function poll() {
  const revision = lookRevision;
  try {
    const response = await fetch("api/state", { cache: "no-store", signal: AbortSignal.timeout(8000) });
    if (!response.ok) throw new Error("State unavailable");
    const state = await response.json();
    if (revision !== lookRevision) return;
    lastState = state;
    render(lastState);
    void refreshDetail();
    const machines = new Set(lastState.agents.map(agent => agent.machine));
    const connectionMessage = lastState.demo ? "demo · demo-node"
      : machines.size === 1 ? [...machines][0] : machines.size ? machines.size + " machines" : "";
    if (connection.hasAttribute("data-error")) showLookError("");
    write(connection, connectionMessage);
    connection.removeAttribute("data-offline");
  } catch {
    write(connection, "dashboard disconnected");
    connection.dataset.offline = "";
    updateResetLabels();
  } finally {
    setTimeout(poll, 3000);
  }
}

poll();
