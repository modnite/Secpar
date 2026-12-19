# Build from the repository root: docker build -f crates/secpar-relay/Dockerfile .
FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY crates/secpar-network crates/secpar-network
COPY crates/secpar-relay crates/secpar-relay
RUN cargo build --release --manifest-path crates/secpar-relay/Cargo.toml

FROM debian:bookworm-slim
COPY --from=build /src/crates/secpar-relay/target/release/secpar-relay /usr/local/bin/secpar-relay
USER nobody
CMD ["secpar-relay"]
