# The shop as a container. docker compose starts it with https in front, see README.md.
FROM rust:1-slim-trixie AS build
WORKDIR /app
COPY Cargo.toml Cargo.lock index.html ./
COPY src src
# The caches make the next build quick; they are not part of the image.
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/app/target \
    cargo build --release --locked && cp target/release/customize /usr/local/bin/

FROM debian:trixie-slim
# The program finds its pages in the folder where it was built: /app, as above.
WORKDIR /app
COPY --from=build /usr/local/bin/customize /usr/local/bin/
COPY index.html style.css app.js api.js auth.html auth.js admin.html admin.js pages.css ./
COPY assets assets
RUN useradd --uid 1000 customize && install -d -o customize -g customize /data
USER customize
ENV CUSTOMIZE_HOST=0.0.0.0 CUSTOMIZE_DATA=/data PORT=4173
VOLUME /data
EXPOSE 4173
CMD ["customize"]
