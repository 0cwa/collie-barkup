FROM docker.io/library/rust:1.90.0-alpine@sha256:b4b54b176a74db7e5c68fdfe6029be39a02ccbcfe72b6e5a3e18e2c61b57ae26 AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked \
 && mkdir -p -m 0700 /out/rootfs/data && chown 65532:65532 /out/rootfs/data \
 && cp target/release/collie-barkup /out/collie-barkup
FROM scratch
COPY --from=build --chmod=0755 /out/collie-barkup /collie-barkup
COPY --from=build --chown=65532:65532 --chmod=0700 /out/rootfs/ /
VOLUME ["/data"]
ENV BARKUP_DATA=/data BARKUP_BIND=0.0.0.0:8082
USER 65532:65532
EXPOSE 8082
HEALTHCHECK --interval=30s --timeout=3s --start-period=5s --retries=3 CMD ["/collie-barkup","healthcheck"]
ENTRYPOINT ["/collie-barkup"]
CMD ["serve"]
