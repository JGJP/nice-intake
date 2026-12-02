const SELF = "nice";
const PEOPLE = {
  alice: { name: "Alice", kind: "human", colour: "#8a3ffc" },
  bob: { name: "Bob", kind: "human", colour: "#007d79" },
  echo: { name: "Echo", kind: "agent" },
  nice: { name: "Nice", kind: "agent" },
};
const PRESETS = {
  suggested: { typing_expiry: 10, quiet_window: 3, extended_quiet_window: 8, incomplete_turn_timeout: 60, hard_cap: 120 },
  fast: { typing_expiry: 5, quiet_window: 2, extended_quiet_window: 4, incomplete_turn_timeout: 8, hard_cap: 20 },
};
const NOTES = {
  none: "no open turn",
  agent: "new turn held until the agent is done",
  quiet: "quiet window running",
  typing: "waiting for typing to end",
  incomplete: "incomplete turn, waiting for more",
};
const DECISIONS = {
  wait: "more is expected, turn held open",
  ignore: "turn closed, not for this agent",
};
// Shown in the chat itself, so a silent agent is never unexplained.
const MARKERS = {
  wait: "waiting for more",
  ignore: "no reply to this turn",
  dispatch: "handed to the agent",
  prompt: "handed to the agent as incomplete",
};
const ANSWERS = {
  addressed: ["addressed", "not addressed"],
  complete: ["complete", "incomplete"],
  loop: ["loop", "no loop"],
};

// Pre-written replies, picked by keyword. Nothing here is generated.
const REPLIES = [
  [/deploy|release|ship/, "The last deploy went out at 14:02 and is healthy."],
  [/backup/, "The nightly backup finished at 02:14 with no errors."],
  [/incident|outage|down/, "Checkout was down for 12 minutes yesterday. About 300 orders failed and have been retried."],
  [/thank/, "You're welcome!"],
  [/\b(hi|hey|hello)\b/, "Hello! What can I do for you?"],
  [/\?/, "Yes, as far as I can tell."],
];
const DEFAULT_REPLY = "Done.";
const PROMPT_REPLY = "It looks like part of your message is missing. What would you like me to do?";

const LEAD_IN =
  /^(hi|hey|hello|yo|ok(ay)?|so|one more thing|(quick )?question|(can|may|could) i ask( you)?( something| a question)?|((hi|hey|hello)[, ]*)?(i have|i've got|got) a (quick )?question.*)[\s!.,?]*$/;
const TRAILING = /(\b(and|but|so|or|is|are|was|the|to|for|with|of|a|an|because|that|if|then)|[,:…]|\.\.\.)$/;
const PLEASANTRY = /\b(thanks?|thank you|welcome|no problem|np|you too|likewise|great|ok(ay)?|cheers|happy to help|glad to help|any ?time)\b|👍/;

const $ = (id) => document.getElementById(id);
const strip = (text) => text.replace(/@\w+/g, "").trim().toLowerCase();
const live = (ids) => ids.map((id) => messages.get(id)).filter((m) => m && !m.deleted);
const quote = (id) => `"${messages.get(id)?.text ?? id}"`;

let engine, config, identity, started;
let messages = new Map();
let order = [];
let timeline = [];
let busy = null;
let context = null;
let last = "idle";
let counter = 0;
let clock = 0;
let typingAs = null;
let typingStarted = 0;
let deadlineTimer, agentTimer, typingTimer;
// Engine calls run one at a time, in order. `generation` changes on reset so stale ones are dropped.
let queue = Promise.resolve();
let generation = 0;
// Jev's answers for the operation in progress, and the first question a rehearsal could not answer.
let answers = new Map();
let missing = null;
let rehearsing = false;

// The stand-in judgements: each returns an answer and the reason for it.
const RULES = {
  addressed(payload) {
    const id = payload.split(SEP)[0];
    const message = messages.get(id);
    if (/\bnice\b/.test(strip(message.text))) return [true, "it names the agent"];
    if (busy && live(busy.ids).some((m) => m.sender === message.sender)) {
      return [true, "the agent is working on this sender's request"];
    }
    const before = live(order.slice(0, order.indexOf(id))).at(-1);
    if (before?.sender === SELF && before.mentions.includes(message.sender)) {
      return [true, "it follows the agent's reply to this sender"];
    }
    return [false, "nothing points at the agent"];
  },
  complete(payload) {
    const texts = live(payload.split(",")).map((m) => strip(m.text));
    if (texts.every((text) => LEAD_IN.test(text))) return [false, "only a greeting or lead-in so far"];
    if (TRAILING.test(texts.at(-1))) return [false, "the last message stops mid-sentence"];
    return [true, "reads as a full request"];
  },
  loop(payload) {
    const texts = live(payload.split(",")).map((m) => strip(m.text));
    return texts.every((text) => PLEASANTRY.test(text) && !text.includes("?"))
      ? [true, "only pleasantries"]
      : [false, "carries something new"];
  },
};

function judge(kind, payload) {
  const name = ["addressed", "complete", "loop"][kind];
  const mode = $(`judge-${name}`).value;
  let answer, reason;
  if (mode === "jev") {
    const key = `${name}${SEP}${payload}`;
    if (!answers.has(key)) {
      missing ??= { name, payload, key };
      return -1;
    }
    [answer, reason] = answers.get(key);
  } else {
    [answer, reason] = mode === "auto" ? RULES[name](payload) : mode === "fail" ? [null, "forced to fail"] : [mode === "yes", "forced"];
  }
  const label = answer === null ? "failed" : ANSWERS[name][answer ? 0 : 1];
  if (!rehearsing) log("judgement", `${name}: ${label} (${reason})`);
  return answer === null ? -1 : Number(answer);
}

function describe(message) {
  const person = PEOPLE[message.sender];
  const target = messages.get(message.replyTo);
  return {
    from: person.name,
    kind: person.kind,
    text: message.text,
    ...(target && { replying_to: { from: PEOPLE[target.sender].name, text: target.text } }),
  };
}

// Asks the server to put one judgement to Jev. A failed call is a failed judgement, as in the spec.
async function askJev({ name, payload }) {
  const [subject, rest] = name === "addressed" ? payload.split(SEP) : [null, payload];
  const turn = rest.split(",").filter(Boolean);
  const start = Math.min(...[subject, ...turn].filter(Boolean).map((id) => order.indexOf(id)));
  const people = config.kind === "direct" ? [identity, SELF] : Object.keys(PEOPLE);
  const body = {
    judgement: name,
    conversation: config.kind,
    participants: people.map((id) => ({ name: PEOPLE[id].name, kind: PEOPLE[id].kind })),
    earlier: live(order.slice(0, start)).slice(-12).map(describe),
    working_on: busy ? live(busy.ids).map(describe) : [],
    turn: live(turn).map(describe),
    message: subject ? describe(messages.get(subject)) : null,
  };
  try {
    const response = await fetch("judge", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    const { probability } = await response.json();
    return [probability >= 0.5, `Jev, probability ${probability.toFixed(2)}`];
  } catch (error) {
    return [null, `Jev could not be reached: ${error.message}`];
  }
}

// The intake asks its judgements synchronously, but Jev is a network call. So an operation is first
// rehearsed on a snapshot to find the next judgement it needs, and run for real once all are known.
async function settle(operation, mine) {
  answers = new Map();
  for (;;) {
    missing = null;
    rehearsing = true;
    engine.snapshot();
    operation();
    engine.restore();
    rehearsing = false;
    if (!missing) return operation();
    const asked = missing;
    const answer = await askJev(asked);
    if (mine !== generation) return null;
    answers.set(asked.key, answer);
  }
}

function enqueue(operation, text) {
  const mine = generation;
  queue = queue
    .then(async () => {
      if (mine !== generation) return;
      if (text) log("event", text);
      const outputs = await settle(operation, mine);
      if (!outputs) return;
      outputs.forEach(apply);
      schedule();
      render();
    })
    .catch((error) => log("event", `error: ${error.message}`));
}

function now() {
  clock = Math.max(clock, Math.round(performance.now()));
  return clock;
}

function log(kind, text) {
  const item = document.createElement("li");
  const time = document.createElement("time");
  time.textContent = ((now() - started) / 1000).toFixed(1);
  const tag = document.createElement("span");
  tag.className = `tag ${kind}`;
  tag.textContent = kind;
  const body = document.createElement("span");
  body.textContent = text;
  item.append(time, tag, body);
  $("log").append(item);
  $("log").scrollTop = $("log").scrollHeight;
}

function readConfig() {
  const capabilities = [...document.querySelectorAll("[data-capability]")].filter((box) => box.checked).map((box) => box.dataset.capability);
  const timers = Object.fromEntries([...document.querySelectorAll("[data-timer]")].map((input) => [input.dataset.timer, Number(input.value) * 1000]));
  return {
    kind: $("kind").value,
    self: SELF,
    capabilities: capabilities.join(","),
    agents: "echo",
    typing_expiry: timers.typing_expiry,
    quiet_window: capabilities.includes("typing") ? timers.quiet_window : timers.extended_quiet_window,
    incomplete_turn_timeout: timers.incomplete_turn_timeout,
    hard_cap: timers.hard_cap,
    backstop: $("backstop").value,
  };
}

function reset() {
  clearTimeout(deadlineTimer);
  clearTimeout(agentTimer);
  clearTimeout(typingTimer);
  generation += 1;
  messages = new Map();
  order = [];
  timeline = [];
  busy = null;
  typingAs = null;
  last = "idle";
  config = readConfig();
  engine.reset(config);
  started = now();
  $("log").replaceChildren();
  $("room").textContent = config.kind === "direct" ? `Direct message with ${PEOPLE[identity].name}` : "Group with Alice, Bob, Echo and Nice";
  $("text").value = "";
  setContext(null);
  render();
}

// Timers that lapsed before the event are handled first, each at its own time.
function feed(fields, text) {
  const at = now();
  enqueue(() => [...engine.tick(at - 1), ...engine.handle(fields, at)], text);
  render();
}

function schedule() {
  clearTimeout(deadlineTimer);
  const at = engine.nextDeadline();
  if (at === null) return;
  deadlineTimer = setTimeout(() => {
    clock = Math.max(now(), at);
    const time = clock;
    enqueue(() => engine.tick(time));
  }, Math.max(0, at - now()));
}

function apply(output) {
  last = output.kind;
  if (output.kind === "notification") {
    busy?.notified.push(output.ids[0]);
    log("notification", `agent told about ${quote(output.ids[0])}`);
    return;
  }
  const held = output.kind === "wait" && engine.waiting();
  const marker =
    held === "incomplete"
      ? `looks unfinished, waiting up to ${config.incomplete_turn_timeout / 1000} s for the rest`
      : held === "agent"
        ? "held until the agent is done"
        : MARKERS[output.kind];
  timeline.push({ decision: output.kind, marker });
  log(output.kind, output.ids.length ? `turn handed over: ${output.ids.map(quote).join(", ")}` : DECISIONS[output.kind]);
  if (output.ids.length) {
    busy = { kind: output.kind, ids: output.ids, notified: [] };
    agentTimer = setTimeout(finishAgent, Number($("agent-delay").value) * 1000);
  }
}

function post(sender, text, mentions, replyTo) {
  const message = { id: `m${++counter}`, sender, text, mentions, replyTo, reactions: 0 };
  messages.set(message.id, message);
  order.push(message.id);
  timeline.push({ id: message.id });
  return message;
}

// The stand-in agent: waits, posts a pre-written reply, then reports agent_done.
function finishAgent() {
  const turn = live(busy.ids);
  // Only a follow-up from someone already in the turn is folded in; anyone else waits for the next turn.
  const senders = new Set(turn.map((m) => m.sender));
  const notified = live([...new Set(busy.notified)].filter((id) => !busy.ids.includes(id)));
  const folded = $("fold").checked ? notified.filter((m) => senders.has(m.sender)) : [];
  const requester = (turn.findLast((m) => m.mentions.includes(SELF)) ?? turn.at(-1))?.sender;
  const asked = [...turn, ...folded].map((m) => strip(m.text)).join(" ");
  let text = busy.kind === "prompt" ? PROMPT_REPLY : (REPLIES.find(([pattern]) => pattern.test(asked))?.[1] ?? DEFAULT_REPLY);
  if (folded.length) text += " I have taken your follow-up into account.";
  const mentions = config.kind === "group" && requester ? [requester] : [];
  if (mentions.length) text = `@${PEOPLE[requester].name} ${text}`;
  busy = null;
  const reply = post(SELF, text, mentions, "");
  feed(["message", reply.id, SELF, mentions.join(","), ""], "Nice replied");
  const handled = folded.map((m) => m.id);
  feed(["agent_done", handled.join(",")], handled.length ? `agent_done, already handled: ${handled.map(quote).join(", ")}` : "agent_done");
}

function stopTyping() {
  clearTimeout(typingTimer);
  if (typingAs === null) return;
  const who = typingAs;
  typingAs = null;
  feed(["typing_stop", who], `${PEOPLE[who].name} stopped typing`);
}

function onInput() {
  if (context?.edit) return;
  if ($("text").value.trim() === "") return stopTyping();
  // Platforms repeat the typing signal while someone keeps typing.
  if (typingAs === null || now() - typingStarted > 4000) {
    const first = typingAs === null;
    typingAs = identity;
    typingStarted = now();
    feed(["typing_start", identity], first ? `${PEOPLE[identity].name} is typing` : null);
  }
  clearTimeout(typingTimer);
  typingTimer = setTimeout(stopTyping, 5000);
}

function onSubmit(event) {
  event.preventDefault();
  const text = $("text").value.trim();
  if (!text) return;
  const mentions = Object.keys(PEOPLE).filter((id) => new RegExp(`@${PEOPLE[id].name}\\b`, "i").test(text));
  const editing = context?.edit;
  const replyTo = context?.reply ?? "";
  $("text").value = "";
  setContext(null);
  if (editing) {
    const message = messages.get(editing);
    Object.assign(message, { text, mentions, edited: true });
    feed(["edit", message.sender, message.id, mentions.join(",")], `${PEOPLE[message.sender].name} edited a message to "${text}"`);
  } else {
    clearTimeout(typingTimer);
    typingAs = null;
    const message = post(identity, text, mentions, replyTo);
    feed(["message", message.id, identity, mentions.join(","), replyTo], `${PEOPLE[identity].name}: "${text}"`);
  }
}

function setContext(next) {
  context = next;
  $("context").hidden = !next;
  if (next) $("context-text").textContent = next.edit ? `Editing ${quote(next.edit)}` : `Replying to ${quote(next.reply)}`;
}

function action(label, run) {
  const button = document.createElement("button");
  button.type = "button";
  button.textContent = label;
  button.addEventListener("click", run);
  return button;
}

function element(tag, className, text) {
  const node = document.createElement(tag);
  node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function row(sender, content) {
  const person = PEOPLE[sender];
  const node = element("div", `message ${person.kind}${sender === SELF ? " self" : ""}`);
  const avatar = element("div", `avatar ${person.kind}`, person.kind === "agent" ? "AI" : person.name[0]);
  if (person.colour) avatar.style.background = person.colour;
  const body = element("div", "body");
  body.append(element("div", "name", `${person.name} · ${person.kind}`), ...content);
  node.append(avatar, body);
  return node;
}

function render() {
  const rows = timeline.map(({ id, decision, marker: text }) => {
    if (decision) {
      const marker = element("div", "marker");
      marker.append(element("span", `tag ${decision}`, decision), element("span", "", text));
      return marker;
    }
    const message = messages.get(id);
    if (message.deleted) {
      const node = row(message.sender, [element("div", "bubble", "message deleted")]);
      node.classList.add("deleted");
      return node;
    }
    const content = [];
    if (message.replyTo) content.push(element("div", "quote", `replying to ${quote(message.replyTo)}`));
    content.push(element("div", "bubble", message.text));
    const meta = element("div", "meta", [message.edited && "edited", message.reactions && `👍 ${message.reactions}`].filter(Boolean).join(" · "));
    meta.append(
      action("reply", () => {
        setContext({ reply: id });
        $("text").focus();
      }),
    );
    if (message.sender !== SELF) {
      meta.append(
        action("edit", () => {
          stopTyping();
          setContext({ edit: id });
          $("text").value = message.text;
          $("text").focus();
        }),
        action("delete", () => {
          message.deleted = true;
          feed(["delete", id], `${PEOPLE[message.sender].name} deleted ${quote(id)}`);
        }),
        action("👍", () => {
          message.reactions += 1;
          feed(["reaction", identity], `${PEOPLE[identity].name} reacted to ${quote(id)}`);
        }),
      );
    }
    content.push(meta);
    return row(message.sender, content);
  });
  if (busy) {
    const dots = element("div", "bubble dots");
    dots.append(element("span", ""), element("span", ""), element("span", ""));
    rows.push(row(SELF, [dots]));
  }
  if (!rows.length) rows.push($("empty").content.cloneNode(true));
  $("messages").replaceChildren(...rows);
  $("messages").scrollTop = $("messages").scrollHeight;
}

function timer(name, at, length, time) {
  const running = at !== null;
  $(`bar-${name}`).style.width = running ? `${Math.min(100, Math.max(0, 100 * (1 - (at - time) / length)))}%` : "0";
  $(`left-${name}`).textContent = running ? `${(Math.max(0, at - time) / 1000).toFixed(1)} s` : "";
}

function frame() {
  const time = now();
  const waiting = engine.waiting();
  const until = engine.waitingUntil();
  $("tag").className = `tag ${last}`;
  $("tag").textContent = last;
  $("note").textContent = busy && waiting === "none" ? "the agent is working" : NOTES[waiting];
  timer("quiet", waiting === "quiet" ? until : null, config.quiet_window, time);
  timer("incomplete", waiting === "incomplete" ? until : null, config.incomplete_turn_timeout, time);
  timer("cap", engine.hardCap(), config.hard_cap, time);
  requestAnimationFrame(frame);
}

function preset(name) {
  for (const button of document.querySelectorAll("[data-preset]")) button.classList.toggle("selected", button.dataset.preset === name);
  if (!name) return;
  for (const input of document.querySelectorAll("[data-timer]")) input.value = PRESETS[name][input.dataset.timer];
}

async function start() {
  for (const [id, person] of Object.entries(PEOPLE)) {
    if (id !== SELF) $("identity").add(new Option(`${person.name} (${person.kind})`, id));
  }
  identity = $("identity").value;
  preset("fast");
  // Without the server (a plain static host) there is no Jev, and the coded rules answer instead.
  const jev = await fetch("health")
    .then((response) => response.json())
    .then((health) => health.jev === true)
    .catch(() => false);
  if (!jev) {
    for (const option of document.querySelectorAll('option[value="jev"]')) option.remove();
    $("judge-help").textContent = "Simple coded rules answer here, because this copy has no server to ask Jev. Force an answer, or a failure, to reach any path in the spec.";
  }
  try {
    engine = await loadEngine("nice_engine.wasm", judge);
  } catch (error) {
    $("messages").replaceChildren(element("div", "empty", `The intake could not be loaded (${error.message}). If you are running this locally, build it with scripts/build_playground.sh and serve the playground folder over HTTP.`));
    return;
  }
  $("composer").addEventListener("submit", onSubmit);
  $("text").addEventListener("input", onInput);
  $("reset").addEventListener("click", reset);
  $("context-cancel").addEventListener("click", () => {
    if (context?.edit) $("text").value = "";
    setContext(null);
  });
  $("identity").addEventListener("change", () => {
    stopTyping();
    identity = $("identity").value;
    if (config.kind === "direct") reset();
  });
  $("settings").addEventListener("change", (event) => {
    if (event.target.dataset.timer) preset(null);
    reset();
  });
  for (const button of document.querySelectorAll("[data-preset]")) {
    button.addEventListener("click", () => {
      preset(button.dataset.preset);
      reset();
    });
  }
  reset();
  requestAnimationFrame(frame);
}

start();
