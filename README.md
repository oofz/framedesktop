# Frame Desktop

Frame Desktop shows your Windows PC desktop inside your VR headset. One executable (`FrameDesktop.exe`) supports SteamVR and standalone streaming.

## Install and Set Up in Steam

### 1. Download Frame Desktop

1. Open the [latest GitHub Release](https://github.com/oofz/framedesktop/releases/latest).
2. Download `FrameDesktop.exe`.
3. Create a permanent folder on your PC for Frame Desktop (for example, `C:\Games\FrameDesktop`).
4. Move `FrameDesktop.exe` into that folder.

> **Note:** Steam links directly to `FrameDesktop.exe` at the folder path you select.

### 2. Add Frame Desktop to Your Steam Library

1. Open Steam on your Windows PC.
2. In the top menu bar, select **Games**.
3. Select **Add a Non-Steam Game to My Library**.
4. Select **Browse**.
5. Open your Frame Desktop folder.
6. Select `FrameDesktop.exe`.
7. Select **Open**.
8. Select **Add Selected Programs**.

To show Frame Desktop inside your SteamVR library:

1. In your Steam library, right-click **FrameDesktop**.
2. Select **Properties**.
3. Under **Shortcut**, enable **Include in VR Library**.
4. Close the **Properties** window.

### 3. Start Frame Desktop

1. Connect your VR headset to your PC.
2. Start SteamVR.
3. In Steam or SteamVR, select **FrameDesktop**.
4. Select **Play**.

> **Note:** Launch Options remain empty. When SteamVR is active, Frame Desktop opens the VR desktop scene automatically. When SteamVR is closed, Frame Desktop starts in Standalone mode and shows the headset setup and pairing steps. On first launch, Frame Desktop writes SteamVR artwork beside the executable and fills in missing Steam Library cards, hero banner, logo, and icon for your non-Steam shortcut (restart Steam once to load the new library artwork).

---

## Build from Source

### Requirements

- Windows 10 or Windows 11 (x64) with the Windows 10/11 SDK (`rc.exe`) and MSVC Build Tools
- Rust stable toolchain (`rustup` and `cargo`)
- For the ARM64 headset client and full release packages: `zig` (0.16.0), `cargo-zigbuild`, and the Rust `aarch64-unknown-linux-gnu` target

### Build the Windows Host

1. Open a terminal in the repository root.
2. Run the release build command:

```powershell
cargo build --release --locked -p framedesktop-host --no-default-features
```

3. Find the executable at `target\release\FrameDesktop.exe`.

> **Note:** A host build without `FRAME_DESKTOP_CLIENT_BIN` supports SteamVR mode only. Release builds with `cargo xtask dist` pack the ARM64 headset client inside `FrameDesktop.exe`.

### Build the ARM64 Headset Client

1. Install the ARM64 Linux target:

```sh
rustup target add aarch64-unknown-linux-gnu
```

2. Install `zig` and `cargo-zigbuild` on `PATH`.
3. Run the client build command:

```sh
cargo xtask client
```

4. Find the stripped binary at `target/aarch64-unknown-linux-gnu/dist/framedesktop-client`.

### Build a Complete Release Package

1. On Windows with `zig` and `cargo-zigbuild` on `PATH`, run:

```powershell
cargo xtask dist
```

2. If you built the headset client on another machine, set `FRAME_DESKTOP_PREBUILT_CLIENT` before you run `cargo xtask dist`:

```powershell
$env:FRAME_DESKTOP_PREBUILT_CLIENT = "path\to\framedesktop-client"
cargo xtask dist
```

`cargo xtask dist` runs release-feature tests, builds both binaries without dev code, and packs the ARM64 client inside `FrameDesktop.exe`. It then scans both binaries for dev strings and local paths and writes `dist\windows\FrameDesktop.exe` and `dist\SHA256SUMS`.

### Run Tests

1. Run the protocol tests:

```powershell
cargo test --locked -p framedesktop-protocol
```

2. Run the client tests:

```powershell
cargo test --locked -p framedesktop-client
```

3. Run the Windows host tests:

```powershell
cargo test --locked -p framedesktop-host -- --skip headset_session_points_defaults_at_steam_and_puts_them_back
```

### Automated Builds on GitHub Actions

Every push to `main` and every pull request runs `.github/workflows/build.yml`. The workflow tests and builds the Linux ARM64 client on Ubuntu. It then tests and builds `FrameDesktop.exe` with the client packed inside on Windows and uploads `FrameDesktop.exe` and `SHA256SUMS` as workflow artifacts.

To publish a GitHub Release with `FrameDesktop.exe` attached:

1. Create a version tag that starts with `v`:

```sh
git tag v0.1.0
```

2. Push the tag to GitHub:

```sh
git push origin v0.1.0
```

3. Wait for the **Build Frame Desktop** workflow to complete.

---

## Repository Structure

| Path | Purpose |
| --- | --- |
| `crates/host/` | Windows desktop app, SteamVR scene, capture, encoder, and audio host |
| `crates/client/` | Linux ARM64 OpenXR headset client and shared Material 3 UI modules |
| `crates/protocol/` | Shared transport, cryptography, pairing, and rate logic |
| `xtask/` | Release packager, binary dev-path scanner, and `SHA256SUMS` generator |
| `assets/` | Compiled icon (`icon.ico`) and bundled Steam and SteamVR artwork PNGs |
| `steam/` | SteamVR manifest templates and ARM64 headset launch script |
| `.cargo/config.toml` | Cargo alias that enables `cargo xtask` commands |
| `.github/workflows/build.yml` | GitHub Actions workflow for CI tests, executable builds, and releases |

---

## License

Frame Desktop is free and open-source software licensed under the [GNU General Public License v3.0](LICENSE) (`GPL-3.0-or-later`). Bundled Roboto font files are licensed under the Apache License 2.0.
