ARG BUILDKIT_SBOM_SCAN_CONTEXT=true
ARG BUILDKIT_SBOM_SCAN_STAGE=build
FROM rust:1.100.1-alpine@sha256:2f8c15e04967a212aa08ed42123f793030e0db65b3d5da840b54cc48ef4bd51b AS build

RUN apk add --no-cache build-base
WORKDIR /src
COPY engine/Cargo.toml engine/Cargo.lock ./
COPY engine/src ./src
COPY engine/assets ./assets
RUN CARGO_PROFILE_RELEASE_LTO=thin \
    CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 \
    CARGO_PROFILE_RELEASE_STRIP=symbols \
    cargo build --locked --release \
    && mkdir -m 0700 /cache \
    && chown 65532:65532 /cache

FROM scratch
LABEL org.opencontainers.image.source="https://github.com/jdubois/cacheteria" \
      org.opencontainers.image.licenses="Apache-2.0" \
      org.opencontainers.image.description="Local Maven cache engine and read-only dashboard; run with -p 127.0.0.1:7878:7878"
COPY --from=build /src/target/release/cacheteria /cacheteria
COPY --from=build --chown=65532:65532 --chmod=0700 /cache /cache
COPY LICENSE /licenses/cacheteria/LICENSE
USER 65532:65532
ENV CACHETERIA_DIR=/cache \
    CACHETERIA_DOCKER_DASHBOARD_PORT=7878
EXPOSE 7878
WORKDIR /workspace
ENTRYPOINT ["/cacheteria"]
CMD ["start"]
