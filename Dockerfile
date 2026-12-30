FROM rust:1.100.1-slim-trixie@sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e AS build
RUN rustup target add wasm32-unknown-unknown
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY wasm ./wasm
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    cargo build --release --locked --bin hexfield-web && \
    cargo build --release --locked -p hexfield-wasm --target wasm32-unknown-unknown

FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
LABEL org.opencontainers.image.source=https://github.com/pungoyal/hexfield \
      org.opencontainers.image.description="Hexfield: a hex-board settling and trading game" \
      org.opencontainers.image.licenses=MIT
RUN useradd --create-home --uid 10001 hexfield && install -d -o hexfield -m 700 /data /backups
COPY --from=build /src/target/release/hexfield-web /usr/local/bin/hexfield-web
COPY static /usr/local/share/hexfield/static
COPY --from=build /src/target/wasm32-unknown-unknown/release/hexfield_wasm.wasm /usr/local/share/hexfield/static/hexfield.wasm
USER hexfield
WORKDIR /data
ENV HEXFIELD_HOME=/data
VOLUME /data
EXPOSE 8765
ENTRYPOINT ["hexfield-web", "--lan", "--no-browser"]
ARG HEXFIELD_BUILD
ENV HEXFIELD_BUILD=$HEXFIELD_BUILD
