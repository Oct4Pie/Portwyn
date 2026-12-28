# Optional labwc 0.9.8 window metadata build.
FROM portwyn-labwc-build-base:0.9.8
COPY labwc-toplevel-process.patch portwyn-toplevel-process.c portwyn-toplevel-process-v1.xml /build/
RUN cd /build/labwc-0.9.8 \
    && patch --fuzz=0 -p1 < /build/labwc-toplevel-process.patch \
    && cp /build/portwyn-toplevel-process.c src/ \
    && cp /build/portwyn-toplevel-process-v1.xml protocols/ \
    && meson setup --reconfigure build \
    && meson compile -C build \
    && DESTDIR=/out meson install --skip-subprojects -C build \
    && cp /build/labwc-toplevel-process.patch /build/portwyn-toplevel-process.c \
        /build/portwyn-toplevel-process-v1.xml /out/usr/share/doc/labwc/portwyn-build/ \
    && cd /out/usr/share/doc/labwc/portwyn-build \
    && sha256sum labwc-toplevel-process.patch portwyn-toplevel-process.c \
        portwyn-toplevel-process-v1.xml >> source.sha256
