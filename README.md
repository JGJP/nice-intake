# nice-intake

The reference intake for [NICE](https://github.com/JGJP/nice-protocol), a protocol for how an AI agent takes part in text chat, and a playground for trying it in the browser.

**[Open the playground](https://jgjp.github.io/nice-intake/)**

## What is here

| Path | Contents |
|---|---|
| [`src/lib.rs`](src/lib.rs) | The reference intake: one state machine per conversation, in Rust, with no clock, no model and no dependencies. The caller passes the time and answers the judgements. |
| [`tests/conformance.rs`](tests/conformance.rs) | A runner for the NICE conformance scenarios. |
| [`SPEC_COMMIT`](SPEC_COMMIT) | The commit of nice-protocol whose scenarios the tests run. |
| [`playground/`](playground) | A static page where you chat as any participant and watch each decision, timer and judgement. |
| [`playground/engine/`](playground/engine) | A small crate that builds the reference intake to WebAssembly for the page. |

## Testing

```sh
cargo test
```

The first run downloads the scenarios for the pinned commit into `target/spec/`. To test against a newer spec, put its commit hash in `SPEC_COMMIT`.

## Running the playground

```sh
rustup target add wasm32-unknown-unknown   # once
scripts/build_playground.sh
python3 -m http.server -d playground 8000  # then open http://localhost:8000
```

The agent's replies are pre-written. The three judgements are answered by simple coded rules in `playground/app.js`, which you can override in the page; no model is called.

## Contributing

Issues and pull requests are on [GitHub](https://github.com/JGJP/nice-intake). The repository is also pushed to [Codeberg](https://codeberg.org/setter/nice-intake). Changes to the protocol itself belong in [nice-protocol](https://github.com/JGJP/nice-protocol).

## Licence

Copyright 2026 J Garcia. Licensed under either the [MIT licence](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE), at your option.
