FROM docker.io/library/archlinux@sha256:97119fd9e21219b02b3c14ba256c9d3c0d031d07fc26c836c41ed793beeb5b74
RUN pacman -Syu --noconfirm --needed \
    git python rustup glib2 wayland libxkbcommon mesa fontconfig \
    vulkan-icd-loader curl openssl adwaita-fonts \
    && useradd --create-home --uid 20000 builder
USER builder
ENV CARGO_HOME=/home/builder/.cargo CARGO_TARGET_DIR=/home/builder/target \
    CARGO_BUILD_JOBS=8 ICED_TEST_BACKEND=software RUSTUP_TOOLCHAIN=1.99.1
RUN rustup toolchain install 1.99.1 --profile minimal --no-self-update
COPY --chown=builder:builder . /home/builder/app
COPY --chown=builder:builder .github/workflows/native-test.sh /home/builder/native-test.sh
RUN cd /home/builder/app && cargo fetch --locked
WORKDIR /home/builder/app
ENTRYPOINT ["bash", "/home/builder/native-test.sh"]
