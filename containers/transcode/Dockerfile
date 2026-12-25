FROM public.ecr.aws/docker/library/rust:1-bookworm@sha256:ade39a710ef85f3506cffcfec3e8a24ba090badef1dff2fb798f71d878833fea AS server
WORKDIR /src
COPY . .
RUN cargo build --locked --release -p nntune-transcode-server \
 && install -m0755 target/release/nntune-transcode-server /usr/local/bin/nntune-transcode-server

FROM public.ecr.aws/docker/library/debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e AS runtime
# ffmpeg ships the encoder and ffprobe (the self-test's validity oracle).
RUN apt-get update && apt-get install -y --no-install-recommends ffmpeg \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --home-dir /scratch transcode \
 && mkdir -p /scratch && chown transcode:transcode /scratch
COPY --from=server /usr/local/bin/nntune-transcode-server /usr/local/bin/nntune-transcode-server
ENV TRANSCODE_SCRATCH_DIR=/scratch TRANSCODE_FFMPEG_BIN=/usr/bin/ffmpeg
USER transcode
EXPOSE 8080
CMD ["/usr/local/bin/nntune-transcode-server"]
