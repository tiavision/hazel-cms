# The sintera container image: the static musl binary on distroless (CA certificates, no shell,
# a non-root user). The release workflow builds the binaries first, into dist/<arch>/sintera, so
# the image needs no Rust toolchain and builds the same for amd64 and arm64:
#
#   cargo zigbuild --release -p sintera-server --target x86_64-unknown-linux-musl
#   mkdir -p dist/amd64/licenses && cp target/x86_64-unknown-linux-musl/release/sintera dist/amd64/
#   cp LICENSE dist/amd64/licenses/
#   docker build -t sintera .
#
# Run: docker run -p 8080:8080 -v sintera-data:/data sintera
# Mount your own models over /models, and set config by environment (SINTERA_CMS__PUBLIC_URL, ...)
# or mount a TOML file and pass `--config /etc/sintera.toml`. See docs/deploy.md.

FROM gcr.io/distroless/static-debian12:nonroot
ARG TARGETARCH
COPY --chmod=0755 dist/${TARGETARCH}/sintera /usr/local/bin/sintera
COPY dist/${TARGETARCH}/licenses /licenses
COPY models /models
# An empty directory the non-root user owns, so a new volume at /data is writable.
COPY --from=gcr.io/distroless/static-debian12:nonroot --chown=65532:65532 /home/nonroot /data
ENV SINTERA_LISTEN=0.0.0.0:8080 \
    SINTERA_CMS__DATA_DIR=/data \
    SINTERA_CMS__MODELS_DIR=/models
USER 65532:65532
WORKDIR /data
VOLUME /data
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/sintera"]
CMD ["serve"]
