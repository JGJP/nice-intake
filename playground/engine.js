// Loads the reference intake (nice_engine.wasm) and wraps its text interface.
const SEP = "\x1f";

async function loadEngine(url, judge) {
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();
  let wasm;
  const text = (ptr, len) => decoder.decode(new Uint8Array(wasm.memory.buffer, ptr, len));
  const imports = { env: { judge: (kind, ptr, len) => judge(kind, text(ptr, len)) } };
  const bytes = await (await fetch(url)).arrayBuffer();
  wasm = (await WebAssembly.instantiate(bytes, imports)).instance.exports;

  const write = (string) => {
    const data = encoder.encode(string);
    // Reserving the buffer can grow the memory, so take the pointer before the view.
    const ptr = wasm.buffer(data.length);
    new Uint8Array(wasm.memory.buffer, ptr, data.length).set(data);
    return data.length;
  };
  const outputs = (len) =>
    text(wasm.buffer_ptr(), len)
      .split("\n")
      .filter(Boolean)
      .map((line) => {
        const [kind, ids = ""] = line.split(SEP);
        return { kind, ids: ids.split(",").filter(Boolean) };
      });
  const time = (value) => (value < 0 ? null : value);

  return {
    reset: (config) => wasm.reset(write(Object.entries(config).map(([key, value]) => `${key}=${value}`).join("\n"))),
    handle: (fields, now) => outputs(wasm.handle(write(fields.join(SEP)), now)),
    tick: (now) => outputs(wasm.tick(now)),
    snapshot: () => wasm.snapshot(),
    restore: () => wasm.restore(),
    nextDeadline: () => time(wasm.next_deadline()),
    hardCap: () => time(wasm.hard_cap()),
    waiting: () => ["none", "agent", "quiet", "typing", "incomplete"][wasm.waiting()],
    waitingUntil: () => time(wasm.waiting_until()),
  };
}
