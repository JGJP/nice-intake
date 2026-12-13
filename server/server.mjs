// Serves the playground and answers its judgements with Jev, so the API key stays on the server.
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { extname, join } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = fileURLToPath(new URL("../playground/", import.meta.url));
const KEY = process.env.TYPESAFE_API_KEY;
const PORT = process.env.PORT ?? 8000;
const TYPES = {
  ".html": "text/html; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".wasm": "application/wasm",
};
const PER_MINUTE = 60;
// Pages on other origins, such as the NICE Protocol homepage, that may ask for judgements.
const ORIGINS = (process.env.ALLOWED_ORIGINS ?? "").split(",").map((origin) => origin.trim()).filter(Boolean);

// Each judgement is one narrow question over the conversation. Paths in backticks point into the state.
const QUESTIONS = {
  addressed: {
    type: "noul",
    instructions: "Is `message` addressed to the AI agent named in `agent`, meaning its sender expects that agent to respond?",
    criteria: {
      true: "The sender is talking to the agent: the message names the agent, continues an exchange with it, follows up on what the agent is doing in `agent_is_working_on`, or asks for something only the agent was handling.",
      false: "The message is for other participants or for the group in general, or is chatter that expects no response from the agent.",
    },
  },
  complete: {
    type: "noul",
    instructions: "Has the sender in `open_turn` finished saying what they want from the agent named in `agent`, so that the agent can act on it now?",
    criteria: {
      true: "The turn reads as a finished request, question or statement that can be answered as it stands.",
      false: "The turn is only a greeting or a lead-in, stops mid-thought, or says that more is coming.",
    },
  },
  loop: {
    type: "noul",
    instructions: "Would a reply from the agent named in `agent` to `open_turn` only continue a pointless back-and-forth between AI agents?",
    criteria: {
      true: "`open_turn` comes from another agent and only acknowledges, thanks or repeats what was already said in `earlier_messages`, with no new request or information.",
      false: "`open_turn` carries a new request, question or information for the agent to act on.",
    },
  },
  effect: {
    type: "choice",
    instructions: "The agent named in `agent` is busy with the work requested in `agent_is_working_on`. How does `open_turn` bear on that work?",
    criteria: {
      separate: "It is another matter: a different question or a remark that leaves the work in progress as it is.",
      change: "It alters the work in progress: it narrows, extends, corrects or redirects what the agent was asked to do.",
      cancel: "It calls the work in progress off: the sender wants the agent to stop.",
    },
  },
  response: {
    type: "noul",
    instructions: "Is a sign that `open_turn` was seen, such as an emoji reaction, all the response it calls for from the agent named in `agent`?",
    criteria: {
      true: "The turn only thanks, agrees, acknowledges or signs off, and asks for nothing.",
      false: "The turn asks a question, makes a request or says something that needs an answer in words.",
    },
  },
};

const text = (value, length) => String(value ?? "").slice(0, length);
const message = (m) => ({
  from: text(m?.from, 40),
  kind: m?.kind === "agent" ? "agent" : "human",
  text: text(m?.text, 500),
  ...(m?.replying_to && { replying_to: { from: text(m.replying_to.from, 40), text: text(m.replying_to.text, 200) } }),
});
const list = (value) => (Array.isArray(value) ? value : []).slice(-20).map(message);

function state(body) {
  return {
    agent: { name: "Nice", kind: "agent" },
    conversation: body.conversation === "direct" ? "direct, between the agent and one other participant" : "group",
    participants: (Array.isArray(body.participants) ? body.participants : []).slice(0, 8).map((p) => ({ name: text(p?.name, 40), kind: p?.kind === "agent" ? "agent" : "human" })),
    earlier_messages: list(body.earlier),
    agent_is_working_on: list(body.working_on),
    open_turn: list(body.turn),
    ...(body.message && { message: message(body.message) }),
  };
}

async function judge(body) {
  const question = QUESTIONS[body.judgement];
  if (!question) return [400, { error: "unknown judgement" }];
  const response = await fetch("https://api.typesafe.ai/v1/systemone", {
    method: "POST",
    headers: { authorization: `Bearer ${KEY}`, "content-type": "application/json" },
    body: JSON.stringify({ model: "jev-latest", state: state(body), questions: { answer: question } }),
    signal: AbortSignal.timeout(5000),
  });
  if (!response.ok) return [502, { error: `Jev answered ${response.status}` }];
  const { answer } = (await response.json()).answers;
  return [200, answer.type === "choice" ? { choice: answer.choice, confidence: answer.confidence } : { probability: answer.noul }];
}

const windows = new Map();
function allowed(address) {
  const minute = Math.floor(Date.now() / 60000);
  const window = windows.get(address);
  if (window?.minute !== minute) {
    if (windows.size > 10000) windows.clear();
    windows.set(address, { minute, count: 1 });
    return true;
  }
  return ++window.count <= PER_MINUTE;
}

async function read(request) {
  let data = "";
  for await (const chunk of request) {
    data += chunk;
    if (data.length > 50000) throw new Error("too large");
  }
  return JSON.parse(data);
}

function send(response, status, body, type = "application/json") {
  response.writeHead(status, { "content-type": type, "cache-control": "no-cache", ...response.cors });
  response.end(type === "application/json" ? JSON.stringify(body) : body);
}

createServer(async (request, response) => {
  const { pathname } = new URL(request.url, "http://localhost");
  const origin = request.headers.origin;
  if (origin && ORIGINS.includes(origin) && (pathname === "/health" || pathname === "/judge")) {
    response.cors = { "access-control-allow-origin": origin, "access-control-allow-headers": "content-type", vary: "origin" };
    if (request.method === "OPTIONS") return send(response, 204, "", "text/plain");
  }
  try {
    if (pathname === "/health") return send(response, 200, { jev: Boolean(KEY) });
    if (pathname === "/judge") {
      if (request.method !== "POST" || !KEY) return send(response, 404, { error: "not found" });
      const address = text(request.headers["x-forwarded-for"], 100).split(",")[0].trim() || request.socket.remoteAddress;
      if (!allowed(address)) return send(response, 429, { error: "too many requests" });
      return send(response, ...(await judge(await read(request))));
    }
    const file = pathname === "/" ? "index.html" : pathname.slice(1);
    const type = TYPES[extname(file)];
    if (!type || !/^[\w.-]+$/.test(file)) return send(response, 404, { error: "not found" });
    send(response, 200, await readFile(join(ROOT, file)), type);
  } catch (error) {
    send(response, error.code === "ENOENT" ? 404 : 500, { error: error.code === "ENOENT" ? "not found" : "server error" });
  }
}).listen(PORT, () => console.log(`listening on ${PORT}`));
