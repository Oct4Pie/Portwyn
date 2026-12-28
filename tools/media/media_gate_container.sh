#!/bin/sh
# The media regression gate's container. With "all" it runs every consumer in
# one container, in the gate's own order (the qualified default). With a
# consumer name, or consumer@arch for half of one, it runs only that, writing
# under .run-<name>, so
# scripts/build-runtime-guest can run several side by side; the staged tree,
# checkout, image, limits, output and log directories arrive in the
# environment. Each container has its own network namespace, display, sound
# server and disposable Proton prefix.
set -eu
consumer=$1
stage=$PORTWYN_MEDIA_GATE_STAGE
project_dir=$PORTWYN_MEDIA_GATE_PROJECT
if test "$consumer" = all; then
    out=$PORTWYN_MEDIA_GATE_OUT
    set --
else
    out="$PORTWYN_MEDIA_GATE_OUT/.run-$consumer"
    mkdir -p "$out"
    chmod 0777 "$out"
    set -- --consumer "${consumer%@*}"
    case "$consumer" in *@*) set -- "$@" --arch "${consumer#*@}" ;; esac
fi
exec docker run --rm --platform linux/arm64 --network none \
    --memory "$PORTWYN_MEDIA_GATE_MEMORY" --cpus "$PORTWYN_MEDIA_GATE_CPUS" \
    --security-opt seccomp=unconfined --cap-add SYS_ADMIN --cap-add NET_ADMIN --cap-add SYS_RESOURCE \
    -e PORTWYN_MEDIA_INIT_SOURCE=/runtime-init-source \
    -v "$stage/sbin/portwyn-runtime-init:/runtime-init-source:ro" \
    -v "$stage/etc/security/limits.d/90-portwyn-audio.conf:/etc/security/limits.d/90-portwyn-audio.conf:ro" \
    -v "$stage/etc/pipewire/pipewire.conf.d/90-portwyn.conf:/etc/pipewire/pipewire.conf.d/90-portwyn.conf:ro" \
    -v "$stage/etc/wireplumber/wireplumber.conf.d/90-portwyn.conf:/etc/wireplumber/wireplumber.conf.d/90-portwyn.conf:ro" \
    -v "$stage/usr/local/bin/portwyn-audio-session:/portwyn-audio-session:ro" \
    -v "$project_dir/tools/media/media_desktop_limits.py:/media-desktop-limits.py:ro" \
    -v "$stage/opt/portwyn/proton:/opt/portwyn/proton:ro" \
    -v "$stage/opt/portwyn/media:/opt/portwyn/media:ro" \
    -v "$stage/opt/portwyn/x86-rootfs:/opt/portwyn/x86-rootfs:ro" \
    -v "$stage/usr/bin/FEX:/usr/bin/FEX:ro" \
    -v "$stage/usr/bin/FEXServer:/usr/bin/FEXServer:ro" \
    -v "$stage/usr/share/fex-emu:/usr/share/fex-emu:ro" \
    -v "$project_dir/build/runtime/native-media-probes/scout-libs:/opt/portwyn/scout-probe:ro" \
    -v "$stage/usr/lib/aarch64-linux-gnu/gstreamer-1.0/libgstasf.so:/usr/lib/aarch64-linux-gnu/gstreamer-1.0/libgstasf.so:ro" \
    -v "$stage/opt/portwyn/chromium:/opt/portwyn/chromium:ro" \
    -v "$project_dir/build/runtime/steam-linuxarm64/1790380355:/opt/portwyn/steam-probe:ro" \
    -v "$stage/usr/local/bin/portwyn-browser:/usr/local/bin/portwyn-browser:ro" \
    -v "$project_dir/tools/media/media_container_session.sh:/media-session.sh:ro" \
    -v "$project_dir/tools/media/media_build_gate.sh:/media-build-gate.sh:ro" \
    -v "$out:/out" "$PORTWYN_MEDIA_GATE_IMAGE" sh /media-build-gate.sh \
        python3 /opt/portwyn/media/media_regression.py --root /opt/portwyn/media --steam /opt/portwyn/steam-probe \
            --scout-libraries /opt/portwyn/scout-probe/x86_64 --output /out "$@" \
    > "$PORTWYN_MEDIA_GATE_LOGS/$consumer.log" 2>&1
