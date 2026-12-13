# nice-intake

The reference intake for the NICE protocol and its browser playground. The spec, glossary, ADRs and conformance scenarios live in [nice-protocol](https://github.com/JGJP/nice-protocol); read the spec there before changing behaviour here.

## Forges

- Issues and PRs live on GitHub only.
- Every push goes to both the GitHub and Codeberg remotes.

## Reference intake

- The crate at the root is the reference intake (`src/lib.rs`) and a runner for the scenarios (`tests/conformance.rs`). Run `cargo test` after any change.
- `SPEC_COMMIT` names the nice-protocol commit whose scenarios the tests run. `scripts/fetch_spec.sh` downloads them into `target/spec/`.
- When the intake and a scenario disagree, work out from the spec text which is wrong. If the spec does not say, fix the spec first, in nice-protocol.
- The intake has no runtime dependencies, no clock and no model. Keep it that way.

## TypeScript intake

- `ts/` is a second intake for Node (`ts/src/index.ts`), with its own runner for the same scenarios (`ts/test/conformance.test.ts`). Run `nr typecheck` and `nr test` in `ts/` after any change.
- It must behave as the reference does. Change behaviour in both, or in neither.
- It has no runtime dependencies. Its source uses only syntax Node can strip, so the tests run without a build.

## Playground

- `playground/` is a static page with no build step apart from the engine. `server/server.mjs` serves it and answers its judgements with Jev; it has no dependencies, so keep it that way. `playground/engine/` wraps the reference intake for WebAssembly; `scripts/build_playground.sh` builds it to `playground/nice_engine.wasm`, which is not committed.
- The page must run the reference intake unchanged. Put behaviour in `src/lib.rs`, never in `playground/engine/` or the JavaScript.
- The Jev questions in `server/server.mjs`, and the fallback rules and the agent's replies in `playground/app.js`, are stand-ins, not part of the protocol.
- The intake asks judgements synchronously and Jev is a network call, so the page rehearses each intake call on a snapshot to learn which judgements it needs (`settle` in `app.js`). Keep every engine call inside `enqueue`.
- The stand-in agent is `handOver` in `app.js`. It must only do what section 10 of the spec tells an agent to do.
- Never put the TypeSafe API key in the repo or the page. It is the `TYPESAFE_API_KEY` variable of the `nice-playground` service on the host.
- The styling follows the Carbon Design System's tokens, written by hand in `playground/style.css`.
- The playground runs as the `nice-playground` systemd service (`node server/server.mjs` from `/opt/nice-playground`) on the niceprotocol.chat host, behind nginx. A push does not redeploy it. The site is https://playground.niceprotocol.chat.
