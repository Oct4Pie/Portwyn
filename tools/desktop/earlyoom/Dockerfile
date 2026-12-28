FROM debian@sha256:3783cc01769c7b2b1b83a5c5ad96c815348e28ed7da68e2e3687004faa906251 AS build
COPY debian.sources /etc/apt/sources.list.d/debian.sources
RUN apt-get update && apt-get install -y --no-install-recommends build-essential=12.9 \
    && rm -rf /var/lib/apt/lists/*
ADD --checksum=sha256:b2fe5e1e071a5a000b22fb9602c068fd69d09c057f0ba972dfc5d85daf464b2a \
    https://codeload.github.com/rfjakob/earlyoom/tar.gz/refs/tags/v1.9.0 /build/source.tar.gz
COPY portwyn-pressure.h portwyn-pressure.patch /build/
ENV CFLAGS="-ffile-prefix-map=/build=/usr/src/earlyoom"
RUN cd /build && tar -xzf source.tar.gz && cd earlyoom-1.9.0 \
    && patch --fuzz=0 -p1 < ../portwyn-pressure.patch \
    && cp ../portwyn-pressure.h . \
    && make VERSION=1.9.0-portwyn earlyoom \
    && strip earlyoom \
    && mkdir -p /out/usr/local/bin /out/usr/share/doc/earlyoom/portwyn \
    && cp earlyoom /out/usr/local/bin/earlyoom \
    && cp LICENSE README.md MANPAGE.md ../source.tar.gz ../portwyn-pressure.h ../portwyn-pressure.patch \
        /out/usr/share/doc/earlyoom/portwyn/ \
    && dpkg-query -W > /out/usr/share/doc/earlyoom/portwyn/builder-packages.lock \
    && cd /out/usr/share/doc/earlyoom/portwyn \
    && sha256sum source.tar.gz portwyn-pressure.h portwyn-pressure.patch > source.sha256
