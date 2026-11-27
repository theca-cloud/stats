# The collector's image: built from source, on its own platform (a plain
# `docker build .` of the clone gives the released image). sqlx's queries are
# checked against the committed .sqlx/, so no database is needed here.
FROM rust:1.98.0-bookworm AS build
WORKDIR /src
COPY . .
RUN SQLX_OFFLINE=true cargo build --release --locked --bin theca-stats

# glibc, on the Debian release the builder is.
FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /src/target/release/theca-stats /theca-stats
# Plain HTTP: TLS is the reverse proxy's.
ENV LISTEN_ADDR=0.0.0.0:8080
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s CMD ["/theca-stats", "healthcheck"]
ENTRYPOINT ["/theca-stats"]
