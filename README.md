# nice-intake

The reference intake for [NICE](https://github.com/JGJP/nice-protocol), a protocol for how an AI agent takes part in text chat, and a playground for trying it in the browser.

**[Open the playground](https://playground.niceprotocol.chat/)**

## What is here

| Path | Contents |
|---|---|
| [`src/lib.rs`](src/lib.rs) | The reference intake: one state machine per conversation, in Rust, with no clock, no model and no dependencies. The caller passes the time and answers the judgements. |
| [`tests/conformance.rs`](tests/conformance.rs) | A runner for the NICE conformance scenarios. |
| [`ts/`](ts) | A second intake, in TypeScript, for Node: the same state machine with judgements that may be asynchronous and state that is plain JSON. It runs the same scenarios. |
| [`SPEC_COMMIT`](SPEC_COMMIT) | The commit of nice-protocol whose scenarios the tests run. |
| [`playground/`](playground) | A static page where you chat as any participant and watch each decision, timer and judgement. |
| [`playground/engine/`](playground/engine) | A small crate that builds the reference intake to WebAssembly for the page. |
| [`server/server.mjs`](server/server.mjs) | A small Node server, with no dependencies, that serves the page and answers its judgements with [Jev](https://docs.typesafe.ai). |

## Testing

```sh
cargo test
```

The TypeScript intake has its own runner:

```sh
cd ts && ni && nr test
```

The first run downloads the scenarios for the pinned commit into `target/spec/`. To test against a newer spec, put its commit hash in `SPEC_COMMIT`. To test against a local checkout of nice-protocol, set `NICE_SCENARIOS` to its `conformance/scenarios` directory.

## Using the TypeScript intake

```ts
import { Conversation } from 'nice-intake'

const conversation = new Conversation(config, storedState)
const outputs = await conversation.handle(event, Date.now(), judge)
// Call tick at conversation.nextDeadline(), and store conversation.state between calls.
```

`judge` answers the five judgements and may return promises. A judgement that returns `undefined`, throws or rejects has failed.

## Running the playground

```sh
rustup target add wasm32-unknown-unknown   # once
scripts/build_playground.sh
TYPESAFE_API_KEY=... node server/server.mjs   # then open http://localhost:8000
```

The agent is a stand-in: its replies are pre-written, and asking it to migrate, rebuild, export, analyse or audit something starts a long task that you can question, change or cancel while it runs. The five judgements (addressed, complete, loop, effect, response) are put to Jev, a small decision model; the questions are in `server/server.mjs`. Without `TYPESAFE_API_KEY`, or on a plain static host, the page falls back to simple coded rules in `playground/app.js`. Either way you can force any answer, or a failure, in the page.

## Deployment

The playground runs at https://playground.niceprotocol.chat as one Node service, `node server/server.mjs`, behind nginx. The `Dockerfile` builds the same service for container hosts. The TypeSafe API key is a variable of the service. The judge endpoint allows 60 requests a minute per address.

## Contributing

Issues and pull requests are on [GitHub](https://github.com/JGJP/nice-intake). The repository is also pushed to [Codeberg](https://codeberg.org/setter/nice-intake). Changes to the protocol itself belong in [nice-protocol](https://github.com/JGJP/nice-protocol).

## Licence

Copyright 2026 J Garcia. Licensed under either the [MIT licence](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE), at your option.
