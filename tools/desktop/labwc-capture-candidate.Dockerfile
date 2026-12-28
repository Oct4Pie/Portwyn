# The desktop compositor: labwc master for toplevel capture (labwc #2968) on
# wlroots 0.20.3, with its own Wayland, protocols, libdrm, xkbcommon and
# pixman. The prefix keeps its alpha.3 name, labwc-capture-unqualified, so
# portwyn-labwc-session, the app and the runtime refresh need no change; it is
# the production compositor, and stock labwc 0.9.8 in /usr/bin stays as the
# portwyn.stock_labwc=1 fallback.
# scripts/build-runtime-guest builds this on runtime-arm64.Dockerfile's
# labwc-build stage and passes patches/wlroots as the wlroots-patches context.
ARG PORTWYN_LABWC_BUILD_BASE=portwyn-labwc-build-base:0.9.8
FROM ${PORTWYN_LABWC_BUILD_BASE}
RUN apt-get update && apt-get install -y --no-install-recommends bison libcmocka-dev libxcb-damage0-dev=1.17.0-2+b1 \
    && apt-get clean && rm -rf /var/lib/apt/lists/*
ENV PORTWYN_CANDIDATE_PREFIX=/opt/portwyn/labwc-capture-unqualified
ENV PKG_CONFIG_PATH=/opt/portwyn/labwc-capture-unqualified/lib/aarch64-linux-gnu/pkgconfig:/opt/portwyn/labwc-capture-unqualified/share/pkgconfig
ENV PATH=/opt/portwyn/labwc-capture-unqualified/bin:$PATH
ENV LD_LIBRARY_PATH=/opt/portwyn/labwc-capture-unqualified/lib/aarch64-linux-gnu
COPY labwc-capture-candidate.patch portwyn-labwc-telemetry.h portwyn-toplevel-process.c portwyn-toplevel-process-v1.xml /candidate/
RUN cd /candidate \
    && curl -fL --retry 2 https://codeload.github.com/labwc/labwc/tar.gz/6ab9d3fe464b31eed25fe2126d6b0dfb6cd0bff4 -o labwc.tar.gz \
    && curl -fL --retry 2 https://gitlab.freedesktop.org/wlroots/wlroots/-/releases/0.20.3/downloads/wlroots-0.20.3.tar.gz -o wlroots.tar.gz \
    && curl -fL --retry 2 https://gitlab.freedesktop.org/wayland/wayland/-/archive/1.24.0/wayland-1.24.0.tar.gz -o wayland.tar.gz \
    && curl -fL --retry 2 https://gitlab.freedesktop.org/wayland/wayland-protocols/-/archive/1.47/wayland-protocols-1.47.tar.gz -o protocols.tar.gz \
    && curl -fL --retry 2 https://gitlab.freedesktop.org/mesa/drm/-/archive/libdrm-2.4.129/drm-libdrm-2.4.129.tar.gz -o drm.tar.gz \
    && printf '%s\n' \
        '9cc9d75b43b3dcde96ab842f59ed31e322d10473088438781beaa1c0fcbad0de  labwc.tar.gz' \
        '461111b1642392c274d09b661147ed53e71e557c096ff63c9ff1ee1831b9fb62  wlroots.tar.gz' \
        '7800858844751fc7113d7df3678dc6b58b26a056176a65c49a059763045bffd5  wayland.tar.gz' \
        'dd2df14ab5f41038257aaedcc4b5fb9ac0ee018f3f0f94af9097028e60d33223  protocols.tar.gz' \
        'f65affb7a1229b65662389931aefdb274efe363681bada44b548829af362313d  drm.tar.gz' \
        | sha256sum -c - \
    && mkdir labwc wlroots wayland protocols drm \
    && tar -xf labwc.tar.gz -C labwc --strip-components=1 \
    && tar -xf wlroots.tar.gz -C wlroots --strip-components=1 \
    && tar -xf wayland.tar.gz -C wayland --strip-components=1 \
    && tar -xf protocols.tar.gz -C protocols --strip-components=1 \
    && tar -xf drm.tar.gz -C drm --strip-components=1
RUN cd /candidate \
    && curl -fL --retry 2 https://github.com/xkbcommon/libxkbcommon/archive/refs/tags/xkbcommon-1.8.0.tar.gz -o xkbcommon.tar.gz \
    && echo '025c53032776ed850fbfb92683a703048cd70256df4ac1a1ec41ed3455d5d39c  xkbcommon.tar.gz' | sha256sum -c - \
    && mkdir xkbcommon && tar -xf xkbcommon.tar.gz -C xkbcommon --strip-components=1 \
    && meson setup xkbcommon/build xkbcommon --buildtype=release --prefix=$PORTWYN_CANDIDATE_PREFIX --libdir=lib/aarch64-linux-gnu \
        -Denable-tools=false -Denable-docs=false -Denable-wayland=false -Denable-x11=false \
    && meson compile -C xkbcommon/build && meson install -C xkbcommon/build
RUN cd /candidate \
    && curl -fL --retry 2 https://gitlab.freedesktop.org/pixman/pixman/-/archive/pixman-0.46.0/pixman-pixman-0.46.0.tar.gz -o pixman.tar.gz \
    && echo '92c1b08db747ff17f9028da3e63168c8ac23204ce62b1a0437607847c8ad6c36  pixman.tar.gz' | sha256sum -c - \
    && mkdir pixman && tar -xf pixman.tar.gz -C pixman --strip-components=1 \
    && meson setup pixman/build pixman --buildtype=release --prefix=$PORTWYN_CANDIDATE_PREFIX --libdir=lib/aarch64-linux-gnu \
        -Dtests=disabled -Ddemos=disabled \
    && meson compile -C pixman/build && meson install -C pixman/build
RUN cd /candidate \
    && meson setup wayland/build wayland --buildtype=release --prefix=$PORTWYN_CANDIDATE_PREFIX --libdir=lib/aarch64-linux-gnu \
        -Dtests=false -Ddocumentation=false \
    && meson compile -C wayland/build && meson install -C wayland/build \
    && meson setup protocols/build protocols --prefix=$PORTWYN_CANDIDATE_PREFIX -Dtests=false \
    && meson install -C protocols/build \
    && meson setup drm/build drm --buildtype=release --prefix=$PORTWYN_CANDIDATE_PREFIX --libdir=lib/aarch64-linux-gnu \
        -Dauto_features=disabled -Dtests=false \
    && meson compile -C drm/build && meson install -C drm/build
COPY --from=wlroots-patches 0001-upstream-defer-dmabuf-completion.patch 0002-probe-require-producer-timeline.patch 0003-xwayland-native-scale.patch 0004-scene-capture-buffer-scale.patch 0005-upstream-queued-x11-events.patch 0006-xwayland-sync-request.patch 0007-xwm-focus-revert-log.patch 0008-drm-cursor-disable.patch 0009-xwayland-hold-unsynced-resize.patch 0010-scene-concealed-damage.patch 0011-xwm-host-hidden.patch 0012-xwm-focus-sequence.patch 0013-drm-custom-mode-rate.patch 0014-scene-hold-picture.patch /candidate/
RUN cd /candidate/wlroots \
    && patch --fuzz=0 -p1 < ../0001-upstream-defer-dmabuf-completion.patch \
    && patch --fuzz=0 -p1 < ../0002-probe-require-producer-timeline.patch \
    && patch --fuzz=0 -p1 < ../0003-xwayland-native-scale.patch \
    && patch --fuzz=0 -p1 < ../0004-scene-capture-buffer-scale.patch \
    && patch --fuzz=0 -p1 < ../0005-upstream-queued-x11-events.patch \
    && patch --fuzz=0 -p1 < ../0006-xwayland-sync-request.patch \
    && patch --fuzz=0 -p1 < ../0007-xwm-focus-revert-log.patch \
    && patch --fuzz=0 -p1 < ../0008-drm-cursor-disable.patch \
    && patch --fuzz=0 -p1 < ../0009-xwayland-hold-unsynced-resize.patch \
    && patch --fuzz=0 -p1 < ../0010-scene-concealed-damage.patch \
    && patch --fuzz=0 -p1 < ../0011-xwm-host-hidden.patch \
    && patch --fuzz=0 -p1 < ../0012-xwm-focus-sequence.patch \
    && patch --fuzz=0 -p1 < ../0013-drm-custom-mode-rate.patch \
    && patch --fuzz=0 -p1 < ../0014-scene-hold-picture.patch
COPY labwc-capture-identity.patch labwc-capture-popups.patch labwc-capture-move.patch labwc-capture-native-cursor.patch portwyn-toplevel-capture.c portwyn-toplevel-capture-v1.xml /candidate/
COPY labwc-capture-client-header-drag.patch labwc-capture-background-pacing.patch labwc-capture-xwayland-focus.patch labwc-capture-missing-layer-surface.patch labwc-capture-game-size.patch portwyn-labwc-capture-background-pacing.h /candidate/
RUN cd /candidate/labwc \
    && patch --fuzz=0 -p1 < ../labwc-capture-candidate.patch \
    && patch --fuzz=0 -p1 < ../labwc-capture-identity.patch \
    && patch --fuzz=0 -p1 < ../labwc-capture-popups.patch \
    && patch --fuzz=0 -p1 < ../labwc-capture-move.patch \
    && patch --fuzz=0 -p1 < ../labwc-capture-native-cursor.patch \
    && patch --fuzz=0 -p1 < ../labwc-capture-client-header-drag.patch \
    && patch --fuzz=0 -p1 < ../labwc-capture-background-pacing.patch \
    && patch --fuzz=0 -p1 < ../labwc-capture-xwayland-focus.patch \
    && patch --fuzz=0 -p1 < ../labwc-capture-missing-layer-surface.patch \
    && patch --fuzz=0 -p1 < ../labwc-capture-game-size.patch \
    && cp ../portwyn-labwc-telemetry.h ../portwyn-toplevel-process.c src/ \
    && cp ../portwyn-toplevel-capture.c ../portwyn-labwc-capture-background-pacing.h src/ \
    && cp ../portwyn-toplevel-process-v1.xml protocols/ \
    && cp ../portwyn-toplevel-capture-v1.xml protocols/ \
    && mv ../wlroots subprojects/wlroots \
    # Only labwc loads the prefix's libraries; its children get the system ones.
    # meson keeps a linker-flag RUNPATH at install.
    && LDFLAGS="-Wl,-rpath,$PORTWYN_CANDIDATE_PREFIX/lib/aarch64-linux-gnu" \
       meson setup build --buildtype=release --prefix=$PORTWYN_CANDIDATE_PREFIX --libdir=lib/aarch64-linux-gnu \
        --wrap-mode=nodownload --force-fallback-for=wlroots-0.20 \
        -Dxwayland=enabled -Dicon=enabled -Dtest=enabled \
        -Dwlroots:renderers=gles2,vulkan -Dwlroots:backends=drm,libinput \
        -Dwlroots:allocators=gbm -Dwlroots:session=enabled -Dwlroots:xwayland=enabled \
    && meson compile -C build \
    && meson test -C build --print-errorlogs \
    && meson install --skip-subprojects -C build \
    && doc=$PORTWYN_CANDIDATE_PREFIX/share/doc/portwyn-build \
    && mkdir -p $doc \
    && cp build/meson-logs/testlog.txt $doc/ \
    && cd /candidate \
    && for name in labwc wlroots wayland protocols drm xkbcommon pixman; do \
        source=$name; test $name != wlroots || source=labwc/subprojects/wlroots; \
        mkdir -p $doc/licenses/$name; \
        find $source -maxdepth 1 -type f \( -iname 'license*' -o -iname 'copying*' \) -exec cp {} $doc/licenses/$name/ \; ; \
        done \
    # libdrm has no licence file; its terms are in the core library's sources.
    && for file in xf86drm.c xf86drm.h xf86drmHash.c xf86drmMode.c xf86drmMode.h xf86drmRandom.c; do \
        printf '%s\n' "drm/$file:"; sed -n '/Copyright/,/\*\//{p;/\*\//q}' drm/$file; echo; \
        done > $doc/licenses/drm/COPYING \
    && for name in labwc wlroots wayland protocols drm xkbcommon pixman; do \
        grep -qs 'Permission\|Copyright' $doc/licenses/$name/* || { echo "no notice for $name" >&2; exit 1; }; \
        done \
    && cp *.tar.gz *.patch *.h *.c *.xml $doc/ \
    && sha256sum *.tar.gz *.patch *.h *.c *.xml > $doc/source.sha256 \
    && dpkg-query -W > $doc/builder-packages.lock
# The runtime takes /out: labwc, the shared libraries it loads from the
# prefix and the build records, without headers, pkg-config files or tools.
RUN prefix=$PORTWYN_CANDIDATE_PREFIX \
    && out=/out$prefix \
    && mkdir -p $out/bin $out/lib/aarch64-linux-gnu $out/share/doc \
    && cp $prefix/bin/labwc $out/bin/ \
    && readelf -d $out/bin/labwc | grep -Eq "R(UN)?PATH.*\[$prefix/lib/aarch64-linux-gnu\]" \
    && cp -P $prefix/lib/aarch64-linux-gnu/*.so.* $out/lib/aarch64-linux-gnu/ \
    && cp -R $prefix/share/doc/portwyn-build $out/share/doc/ \
    && printf '%s\n' labwc_commit=6ab9d3fe464b31eed25fe2126d6b0dfb6cd0bff4 labwc_version=0.20.2 \
        wlroots_version=0.20.3 wayland_version=1.24.0 wayland_protocols_version=1.47 \
        libdrm_version=2.4.129 xkbcommon_version=1.8.0 pixman_version=0.46.0 \
        > $out/share/doc/portwyn-build/build.lock \
    && ! env -u LD_LIBRARY_PATH ldd $out/bin/labwc | grep 'not found' \
    && env -u LD_LIBRARY_PATH ldd $out/bin/labwc | grep -q "libwayland-server.so.0 => $prefix/lib/" \
    && env -u LD_LIBRARY_PATH ldd $out/bin/labwc \
        > $out/share/doc/portwyn-build/labwc.ldd
