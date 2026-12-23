"use strict";

// Pixel robots. A look is one integer, drawn from the agent name and stored by the server (src/looks.rs):
// look = color + 10 * (shape + 8 * (head + 16 * extra)). One cell = one pixel, [x, y, width, height, color].
// Color keys: B body, A and S accents, K ground (holes). Everything else is a literal color.
const Bots = (() => {
  const COLORS = ["#FF5A1F", "#FF2D87", "#FFC21A", "#2BE080", "#2CC9EE", "#4D96FF", "#B983FF", "#E8825A", "#F4E3C8", "#EDEDED"];
  const W = "#FFFFFF", GR = "#A3A3AB", RED = "#FF3B3B";
  const SHAPES = [
    ["classic", [[2, 2, 7, 6, "B"], [1, 3, 9, 4, "B"], [2, 8, 2, 1, "B"], [7, 8, 2, 1, "B"]]],
    ["block", [[1, 2, 9, 6, "B"], [2, 8, 2, 1, "B"], [7, 8, 2, 1, "B"]]],
    ["pear", [[2, 2, 7, 3, "B"], [1, 5, 9, 3, "B"], [1, 8, 3, 1, "B"], [7, 8, 3, 1, "B"]]],
    ["ghost", [[2, 2, 7, 1, "B"], [1, 3, 9, 5, "B"], [1, 8, 1, 1, "B"], [3, 8, 1, 1, "B"], [5, 8, 1, 1, "B"], [7, 8, 1, 1, "B"], [9, 8, 1, 1, "B"]]],
    ["tank", [[2, 2, 7, 4, "B"], [1, 3, 9, 2, "B"], [3, 6, 5, 1, "B"], [1, 7, 9, 2, GR], [2, 8, 1, 1, "K"], [4, 8, 1, 1, "K"], [6, 8, 1, 1, "K"], [8, 8, 1, 1, "K"]]],
    ["slim", [[2, 2, 7, 5, "B"], [1, 4, 1, 1, "B"], [9, 4, 1, 1, "B"], [3, 7, 1, 2, "B"], [7, 7, 1, 2, "B"]]],
    ["crab", [[2, 2, 7, 5, "B"], [1, 3, 9, 3, "B"], [0, 6, 2, 1, "B"], [9, 6, 2, 1, "B"], [0, 7, 1, 2, "B"], [10, 7, 1, 2, "B"], [3, 7, 1, 2, "B"], [7, 7, 1, 2, "B"]]],
    ["bulb", [[2, 2, 7, 1, "B"], [1, 2, 9, 4, "B"], [2, 6, 7, 1, "B"], [3, 7, 5, 1, "B"], [3, 8, 2, 1, "B"], [6, 8, 2, 1, "B"]]],
  ];
  const HEADS = [
    ["antenna", [[4, 0, 3, 1, "A"], [5, 1, 1, 1, "B"]]],
    ["headset", [[2, 1, 7, 1, "A"], [1, 2, 1, 1, "A"], [9, 2, 1, 1, "A"], [0, 3, 1, 3, "A"], [10, 3, 1, 3, "A"], [0, 6, 1, 1, GR], [1, 7, 2, 1, GR]]],
    ["twin antennas", [[3, 0, 1, 2, "B"], [7, 0, 1, 2, "B"], [2, -1, 2, 1, "A"], [7, -1, 2, 1, "S"]]],
    ["fountain", [[5, 0, 1, 2, "A"], [3, -1, 2, 1, "A"], [6, -1, 2, 1, "A"], [2, 0, 1, 1, "A"], [8, 0, 1, 1, "A"]]],
    ["bowler hat", [[3, -1, 5, 2, "#8A5A42"], [3, 1, 5, 1, "A"], [1, 1, 2, 1, "#8A5A42"], [8, 1, 2, 1, "#8A5A42"]]],
    ["lightning", [[6, -2, 2, 1, "#FFC21A"], [5, -1, 2, 1, "#FFC21A"], [4, 0, 3, 1, "#FFC21A"], [5, 1, 1, 1, "#FFC21A"]]],
    ["long ears", [[2, -1, 1, 3, "B"], [8, -1, 1, 3, "B"], [4, 1, 3, 1, "A"]]],
    ["cat ears", [[2, 1, 2, 1, "B"], [2, 0, 1, 1, "B"], [7, 1, 2, 1, "B"], [8, 0, 1, 1, "B"], [3, 1, 1, 1, "A"], [7, 1, 1, 1, "A"]]],
    ["pilot cap", [[2, 1, 7, 2, "#8A4A28"], [3, 0, 5, 1, "#8A4A28"], [3, 1, 2, 1, "A"], [6, 1, 2, 1, "A"]]],
    ["crown", [[2, 0, 1, 2, "#FFC21A"], [5, 0, 1, 2, "#FFC21A"], [8, 0, 1, 2, "#FFC21A"], [2, 1, 7, 1, "#FFC21A"], [5, 1, 1, 1, "A"]]],
    ["mohawk", [[3, 1, 5, 1, "A"], [4, 0, 3, 1, "A"], [5, -1, 1, 2, "S"]]],
    ["propeller", [[3, 1, 5, 1, "A"], [5, 0, 1, 1, GR], [2, -1, 3, 1, "S"], [6, -1, 3, 1, "S"]]],
    ["top hat", [[3, -2, 5, 3, "A"], [3, 0, 5, 1, "S"], [1, 1, 9, 1, "A"]]],
    ["horns", [[1, 0, 1, 2, W], [2, 1, 1, 1, W], [9, 0, 1, 2, W], [8, 1, 1, 1, W]]],
    ["beanie", [[2, 1, 7, 1, "A"], [3, 0, 5, 1, "S"], [5, -1, 1, 1, W]]],
    ["sprout", [[5, 0, 1, 2, "#2BE080"], [3, -1, 2, 1, "#2BE080"], [6, -1, 2, 1, "#2BE080"], [4, 0, 3, 1, "#2BE080"]]],
  ];
  const EXTRAS = [
    ["none", []],
    ["glasses", [[2, 3, 7, 1, "S"], [2, 6, 7, 1, "S"], [2, 4, 1, 2, "S"], [5, 4, 1, 2, "S"], [8, 4, 1, 2, "S"]]],
    ["scarf", [[2, 6, 7, 1, "S"], [7, 7, 1, 1, "S"]]],
    ["bow tie", [[3, 6, 2, 2, "S"], [6, 6, 2, 2, "S"], [5, 6, 1, 1, W]]],
    ["cheeks", [[2, 6, 1, 1, "S"], [8, 6, 1, 1, "S"]]],
    ["beard", [[2, 6, 7, 1, "S"], [4, 7, 3, 1, "S"]]],
  ];
  const COUNT = COLORS.length * SHAPES.length * HEADS.length * EXTRAS.length;
  const parts = look => {
    const color = look % 10, rest = Math.floor(look / 10);
    return { color, shape: rest % 8, head: Math.floor(rest / 8) % 16, extra: Math.floor(rest / 128) % 6 };
  };

  const EYES = {
    open: [[3, 4, 2, 2, "K"], [6, 4, 2, 2, "K"]],
    shut: [[3, 5, 2, 1, "K"], [6, 5, 2, 1, "K"]],
    up: [[3, 3, 2, 2, "K"], [6, 3, 2, 2, "K"]],
    happy: [[2, 4, 3, 1, "K"], [2, 5, 1, 1, "K"], [4, 5, 1, 1, "K"], [6, 4, 3, 1, "K"], [6, 5, 1, 1, "K"], [8, 5, 1, 1, "K"]],
    cross: [[2, 3, 3, 3, "K"], [6, 3, 3, 3, "K"], [3, 4, 1, 1, RED], [7, 4, 1, 1, RED]],
  };
  // eyes, frame 1, frame 2, fixed marks. Frames alternate in steps; frame 1 alone is the resting pose.
  const ACTS = {
    type: ["open", [[-1, 6, 2, 1, "B"], [10, 5, 1, 1, "B"]], [[0, 5, 1, 1, "B"], [10, 6, 2, 1, "B"]], []],
    think: ["up", [[11, 1, 1, 1, W], [12, -2, 2, 2, W]], [[11, 1, 1, 1, W]], []],
    wait: ["open", [], [], []],
    cheer: ["happy", [[0, 1, 1, 3, "B"], [10, 2, 1, 3, "B"], [-1, -1, 1, 1, "#FFC21A"], [12, 1, 1, 1, "#FF2D87"]], [[0, 2, 1, 3, "B"], [10, 1, 1, 3, "B"], [-2, 1, 1, 1, "#2CC9EE"], [12, -1, 1, 1, "#2BE080"]], []],
    error: ["cross", [[12, -1, 1, 3, RED], [12, 3, 1, 1, RED]], [], []],
    sleep: ["shut", [], [], []],
    rest: ["shut", [], [], []],
  };
  const BATTERY = [[13, 3, 1, 1, W], [12, 4, 3, 5, W], [13, 5, 1, 3, "K"]];

  /** Layers of one robot. `low` adds the nearly empty battery beside it. */
  function draw(look, act = "rest", low = false) {
    const p = parts(look);
    const body = COLORS[p.color];
    const accents = COLORS.slice(0, 7).filter((color, i) => i !== p.color && !(p.color === 7 && i === 0));
    const seed = p.shape * 3 + p.head * 5 + p.extra;
    const colors = { B: body, A: accents[seed % accents.length], S: accents[(seed + 2) % accents.length], K: "#0B0B0C" };
    const paint = cells => cells.map(([x, y, w, h, c]) => ({ x, y, w, h, c: colors[c] ?? c }));
    const [eyes, one, two, marks] = ACTS[act];
    return {
      base: paint([...SHAPES[p.shape][1], ...EXTRAS[p.extra][1], ...HEADS[p.head][1]]),
      eyes: paint(EYES[eyes]),
      one: paint(one), two: paint(two),
      marks: paint([...marks, ...(low ? BATTERY : [])]),
      charge: low ? paint([[13, 7, 1, 1, RED]]) : [],
      label: [SHAPES[p.shape][0], HEADS[p.head][0], EXTRAS[p.extra][0]],
    };
  }
  return { COUNT, parts, draw };
})();
