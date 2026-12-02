FROM rust:1-slim AS engine
RUN rustup target add wasm32-unknown-unknown
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src src
COPY playground/engine playground/engine
COPY scripts scripts
RUN scripts/build_playground.sh

FROM node:24-slim
WORKDIR /app
COPY server server
COPY playground/index.html playground/style.css playground/app.js playground/engine.js playground/
COPY --from=engine /app/playground/nice_engine.wasm playground/
CMD ["node", "server/server.mjs"]
