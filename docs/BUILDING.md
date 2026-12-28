# Building from source

Building Portwyn is a developer task. To play games, use a release instead; see
[Getting started](GETTING_STARTED.md).

The scripts below build one component each; there is no one-command setup. A
complete build from a clean Mac hasn't been verified end to end yet.

## Prerequisites

- An Apple-silicon Mac with macOS 26 or later.
- Xcode with the macOS 27.3 SDK and its command-line tools, Homebrew and
  Python 3.14. The KosmicKrisp builder uses `python3.14` for its pinned
  Meson toolchain. The default app build bundles Apple OpenGL, whose builder
  needs the 27.3 SDK; set `PORTWYN_BUNDLE_CGL=0` to build without it.
- Apple's Metal Toolchain, which Xcode installs separately:
  `xcodebuild -downloadComponent MetalToolchain`. The DXMT, KosmicKrisp and
  Apple OpenGL builders need it.
- The Rust toolchain named in `rust-toolchain.toml`.
- An ARM64 Docker environment (for example Colima) for the Linux parts.

The `Brewfile` lists common host tools, including CMake, Ninja, Meson, Bison
and flex. Individual builders check the additional pinned compiler and SDK
versions they need. It leaves out Homebrew's MoltenVK on purpose: Portwyn
builds its own, and a Homebrew copy can load in its place.

Builds need a lot of storage. The runtime build workflow refuses to start with
less than 250 GiB free, and the release workflow with less than 100 GiB; local
builders don't check, so leave the same room yourself. Generated inputs and
outputs go in `build/`. Don't keep personal game disks there.

## Source checks

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --workspace --all-targets --features portwyn-app/developer-tools -- -D warnings
cargo test --workspace
```

Python tools have unit tests in `tools/tests/`; run the ones for the tool you
changed, for example `python3 -m unittest tools.tests.release.test_compat_site`. For
the telemetry service, run `npm ci`, `npm run check` and `npm test` in
`services/telemetry`.

Continuous integration runs the Rust checks on a hosted Mac (except two tests
that need an idle Apple GPU), builds the app with developer tools to check its
native views, runs the launcher and routing Python tests on Linux, and scans
`Cargo.lock` with `cargo audit`.

Source checks need no runtime-manifest key. Use `scripts/build/guest/build-guest-control`
to build the probe for a guest image. The builder supplies a local development
key for development images and requires the release public key for release images.

## Components

The scripts pin source revisions and patch checksums. Use the matching
builders; don't substitute libraries from your Mac. The main entry points are:

- `scripts/build-proton-guest`: Portwyn's ARM64 Proton and its bundled
  translators.
- `scripts/build/guest/build-neptune-guest`: Neptune's ARM64EC and PE32 components.
- `scripts/build/host/build-venus-host`, `scripts/build/host/build-kosmickrisp-host` and
  `scripts/build/host/build-moltenvk-host`: the Mac graphics components. Run
  `scripts/build/host/build-spirv-tools-host` before the KosmicKrisp builder.
- `scripts/build/guest/build-linux-4k` and `scripts/build-runtime-guest`: the kernel and
  the Linux system, including the desktop and guest control programs.
- `scripts/build/app/build-runtime-package`: the versioned, signed Linux package.
- `scripts/build/host/build-pcre2-host`, `scripts/build/host/build-glib-host` and
  `scripts/build/host/build-slirp-host`, in that order, build the networking libraries
  for macOS 26. The app builder verifies the pinned libslirp and GLib
  artifacts before linking. `scripts/build/host/build-xz-host` builds the liblzma used
  by the zstd tool.
- `scripts/build/app/build-macos-app`: the ARM64-only app bundle, which can embed a
  runtime package. Build its Mac components first. The release workflow runs
  these builders from `scripts/build/host/` in this order: `build-pcre2-host`,
  `build-glib-host`, `build-slirp-host`, `build-xz-host`,
  `build-ext4-tools-host`, `build-venus-host`, `build-dxmt-host`,
  `build-virgl-cgl-host` (skip it with `PORTWYN_BUNDLE_CGL=0`),
  `build-spirv-tools-host` and `build-kosmickrisp-host`. The app builder also
  checks the pinned zstd and lz4 tools. Every Mac binary targets macOS 26.0;
  the bundle check refuses one that needs a newer macOS.
- `scripts/build/app/build-dmg`: the installation disk image.

Read each recipe's input checks; some need separately prepared dependencies.
The app and disk-image builders refuse to overwrite an existing
output; some component builders, such as the MoltenVK and Proton ones, update
their `build/runtime/` output in place.

## Metal Shader Converter SDK

Portwyn uses the separate Metal Shader Converter 4.0 beta 3 SDK
(CLI 4.0.3). Its universal
`libmetalirconverter.dylib` must remain unmodified, including Apple's
signature and both slices. The approved dylib SHA-256 is
`cc487a757f431c83483346c06a3ae8558910ecc510ce59b1e4f905d5d6d72bd4`.
Only the ARM64 slice runs. The CLI is a build dependency and is not bundled
with the app; only the dylib is.

### Obtain the exact package

Open Apple's [Metal Shader Converter page](https://developer.apple.com/metal/shader-converter/)
and follow its [downloads link](https://developer.apple.com/download/all/?q=metal+shader+converter).
You sign in with your Apple Account and accept Apple's download terms
yourself. Select the macOS 4.0 beta 3 distribution, whose package is named
`Metal Shader Converter 4.0 beta 3.pkg`. A "current" or "latest" label on the
download page doesn't tell you it matches this pin. Portwyn doesn't automate
account access or move the pin to a newer release.

A package can be inspected and expanded without running its installer:

```sh
msc_package="/absolute/path/to/Metal Shader Converter 4.0 beta 3.pkg"
msc_expanded="$PWD/build/sdk-download/metal-shader-converter-4.0-beta3-expanded"
pkgutil --check-signature "$msc_package"
pkgutil --expand-full "$msc_package" "$msc_expanded"
```

Use a new expansion destination. The retained development SDK is a normalized
tree containing `bin/metal-shaderconverter`, `lib/libmetalirconverter.dylib`,
the `include/metal_irconverter*` directories, `docs/UserManual.md`, and
`LICENSE-EA1844.txt`. The complete 28-file inventory, executable flags, sizes and SHA-256
pins are in `config/metal-shader-converter.json`.
Preserve the original payload bytes and the package's EA1844 license text
when preparing that tree. Do not thin, patch or re-sign either Mach-O file.

If you obtain a new package, check its expanded payload against the manifest
before importing it. A mismatch needs investigation or an explicit pin update.
Editing the inputs to make the checker pass isn't supported.

### Import and verify the pin

On an Apple-silicon Mac using native ARM64 Python, import a normalized SDK:

```sh
python3 tools/msc/msc_sdk.py install --source /absolute/path/to/normalized/msc-sdk
python3 tools/msc/msc_sdk.py verify
python3 tools/msc/msc_sdk.py path
```

The stable location is
`build/sdk/metal-shader-converter-4.0-beta3/`. It is an independent ignored
copy. Import verifies every file, both Apple
signatures and their architectures, and the ARM64 CLI version. A repeat
import verifies the existing copy without replacing it. Missing, changed,
extra or symlinked files fail; the helper has no overwrite/repair mode.
It does not download software, run an installer or modify an installed Portwyn
runtime.

### Build KosmicKrisp with the converter

Release builds always compile KosmicKrisp with the converter: the release
workflow refuses to start without the SDK and sets
`PORTWYN_KOSMICKRISP_MSC_SDK` itself. For a local build, set
`PORTWYN_KOSMICKRISP_MSC_SDK=pinned` to resolve and verify the stable copy; a
caller-supplied SDK path is checked against the same manifest. Without the
variable the builder doesn't use the converter, and importing an SDK doesn't
change that.

```sh
PORTWYN_KOSMICKRISP_MSC_SDK=pinned \
PORTWYN_KOSMICKRISP_SOURCE_DIR="$PWD/build/results/msc-backend-example/source" \
PORTWYN_KOSMICKRISP_OUTPUT_DIR="$PWD/build/results/msc-backend-example/driver" \
scripts/build/host/build-kosmickrisp-host
```

With an MSC SDK set, the source must be `build/results/<name>/source` and the
output `build/results/<name>/driver`; use an unused name. The builder records the SDK manifest
and verifier identities and includes the manifest identity in the MSC compiler
input identity.

After building this driver, and before a release, run
`scripts/check/check-driver-tests <driver folder>`. It runs every driver test
program and names the ones it can't run and what they need.

## Developer tools

For a local app with **SSH access** and **Recovery console**, set
`PORTWYN_BUILD_DEVELOPER_TOOLS=1` when running `scripts/build/app/build-macos-app`.
This enables Cargo's `developer-tools` feature; release builds refuse it. To
show the controls in **Settings → Advanced**, quit Portwyn, run
`defaults write app.portwyn.vm PortwynDeveloperMode -bool true`, then open
Portwyn. To hide them, run
`defaults delete app.portwyn.vm PortwynDeveloperMode` and reopen Portwyn.

| Developer setting | What it does |
| --- | --- |
| **SSH access** | Lets you connect to the desktop with `ssh` from this Mac only (127.0.0.1, port 38722), with a key Portwyn creates. Off by default. Applies the next time Portwyn starts. Needs **Internet access**. **Connect with SSH** → **Copy Command** gives the exact command. |
| **Recovery console** | A private text console into the desktop, for when it doesn't start. Off by default. Applies the next time Portwyn starts. |

For renderer diagnosis, start a developer build from Terminal with
`PORTWYN_RENDERER_SANDBOX=report` to log missing sandbox rules, or
`PORTWYN_RENDERER_SANDBOX=off` to run the renderer without its sandbox.

To try MetalFX Spatial, choose **Standard (1×)** under **Interface scale**
and start the developer executable with `PORTWYN_HOME_PRESENTATION=metalfx`.
Home upscales the whole desktop, including text, to fit the window's backing
pixels, up to twice the source width and height. During a live resize Home
uses the source resolution until you release the window edge.
Check the terminal for `Home MetalFX Spatial` and the input and output sizes.
Picture in Picture keeps its own scaling. Omit the variable to compare the
same game and resolution with normal presentation.

The **Preparing graphics** card, which shows graphics preparation over the
game, is hidden in release builds. In a developer build, turn it on with
`defaults write app.portwyn.vm PortwynGraphicsPreparationNotices -bool true`
and off with `defaults write app.portwyn.vm PortwynGraphicsPreparationNotices -bool false`.
Debug builds show it by default.

When the desktop starts, Portwyn checks that Chromium reports both PID
namespaces and seccomp filtering, using a temporary browser profile. If it
can't confirm both, the desktop's startup log records
`PORTWYN_RUNTIME_WARNING:chromium-sandbox-unverified`. To check yourself, open
`chrome://sandbox` in **Browser**: **PID namespaces** and **Seccomp-BPF
sandbox** should both say **Yes**.

## Distribution builds

Supply a signing secret and matching public key using the manifest-signing
environment variables read by `scripts/build/app/runtime-manifest-key`, and keep the
secret outside the source tree. Configure immutable package hosting and a
matching runtime requirement record. Use `PORTWYN_RELEASE_BUILD=1` and give the
Developer ID identity in `PORTWYN_CODESIGN_IDENTITY`.

The recipes remap compiler source paths so build-machine paths stay out of
the binaries.

Notarization needs Apple credentials configured separately. Licence notices and matching third-party sources must accompany a
distribution as their licences require.
