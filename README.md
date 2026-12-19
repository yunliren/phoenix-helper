# Phoenix Helper

A simple single-window helper for Discord Phoenix (Discord's Rust desktop client) and the [Sunbird](https://github.com/sunbird-tools/sunbird) client mod. English UI, no settings maze.

## What it does

On startup it checks three things (green check / red x):

1. **Is Sunbird installed?**
2. **Is Discord Phoenix installed?**
3. **Version info from Discord and Sunbird** (checked online)

Then, with one click:

- **Version picker** in the download card:
  - **Newest** (default) — the latest stable version from Discord's manifest.
  - **Sunbird recommended** — the build Sunbird has tested.
  - **Other known versions** — Sunbird's previous pin and versions discovered in the manifest deltas.
  - **Custom…** — type any version, for example `2.0.101321`.
- **Download and install <version>** — downloads the chosen build from Discord's stable CDN, verifies SHA-256 when it is known, extracts the brotli archive and installs the contents of `files/`. When the SHA-256 is unknown it warns you, and still validates that the archive decodes and contains `files/` entries before installing.
- **Open with Sunbird** — launches Sunbird, not Discord.exe directly.
- **Install Sunbird** — shown when Sunbird is missing.

The selector is filled from Discord's manifest and Sunbird's `discord.json`. If the selected build is newer than Sunbird's recommendation, the app shows a yellow warning. Discord does not host every old build forever: an unavailable version returns HTTP 403/404 and the app explains that in plain English.

**Open with Sunbird** is only enabled when both Sunbird and Discord Phoenix are installed. After a successful Phoenix install the app refreshes a "Discord Phoenix" launcher: a Start Menu shortcut on Windows (pointing to Sunbird when it is installed, otherwise to `Discord.exe`) and a `.desktop` entry on Linux. macOS is skipped because Sunbird adds its own.

After Sunbird starts, the app watches new Discord processes for up to 10 seconds and reads their executable paths. If Phoenix started, it shows a green "Discord Phoenix started (pid …)". If another Discord install started, it shows a red error naming the real exe path ("Sunbird started Discord from … instead of Discord Phoenix. Sunbird is pointing at the wrong Discord.") with **Reinstall Sunbird** and **Open folder of Sunbird data** buttons. If nothing appeared, the "Discord did not open" error stays visible.

The **Updates** card checks for new Phoenix builds at startup, every 30 minutes while the window is open, and whenever you press **Check now**. It reads the actually installed version (Windows: the `Discord.exe` PE version resource; Linux/macOS: the Sunbird marker or app bundle, with Phoenix Helper's own install record as a fallback) and compares it with Discord's newest stable manifest. It shows either "Discord Phoenix is up to date (x)" or "Update available: x (you have y)" with an **Update now** button that pre-selects that version and starts the install. If the newest build is ahead of Sunbird's recommendation it adds "Sunbird may not support the newest build yet". Network failures only show "Could not check for updates (offline?)".

Process checks are by executable path: only processes under the Phoenix install folder block an update, so a regular Discord or Discord PTB install never does. If Phoenix is running when you press install/update, a warning card appears with **Close Discord** (graceful, Phoenix processes only) and **Try again**; after 10 seconds a **Force close** option appears. Success and failure are shown as visible banners, not only in the log.

Every launch/install/diagnostic line is also written with a timestamp to a persistent log file (rotated at 1 MB); the Details section has an **Open log file** link. Error and success banners never disappear on a timer: dismiss them with the X.

The **Problem check** panel:

- Explains and resets Sunbird safe mode (`unclean-starts` >= 2).
- Warns when the installed Phoenix version is newer than Sunbird's recommendation and installs the recommended version.
- Shows the path in Sunbird's `discord.txt`. If it points outside the Phoenix install, it warns "Sunbird is set to start a different Discord: …" and offers **Reinstall Sunbird** (close all Discord apps first; the installer will ask which Discord to start).
- Lists every Discord install it can find (Phoenix, regular Discord, PTB) with its version, marking the Phoenix one and the one Sunbird currently targets.
- Reports when `plugins.json` has an empty `enabled` list but plugin files exist.

The **Shortcuts** subsection under Problem check:

- Creates/refreshes the canonical **Discord Phoenix (Sunbird)** shortcut (pointing at `sunbird.exe` when Sunbird is installed, otherwise the Phoenix `Discord.exe`).
- Lists every Discord/Phoenix/Sunbird `.lnk` (Windows) or `.desktop` (Linux) entry from the Start Menu/applications folder and Desktop, with its resolved target, tagged `[OK]`, `[WRONG]`, `[DUPLICATE]` or `[STALE]`.
- **Fix shortcuts** refreshes the canonical shortcut and retargets an existing "Discord Phoenix" shortcut at Sunbird. The checkbox **also remove duplicate Discord shortcuts** (off by default) only removes Phoenix-named duplicates that point nowhere useful; Discord's own shortcuts are never deleted.
- The list collapses automatically when there are more than 5 entries.

## Build

Requirements: current Rust stable (this project was built with Rust 1.97.1).

```powershell
cargo build --release
```

Output:

- Windows: `target\release\phoenix-helper.exe`
- Linux/macOS: `target/release/phoenix-helper`

Release profile: `lto = "fat"`, `codegen-units = 1`, `opt-level = "s"`, `strip = true`.

The Windows exe is built with the **static CRT** (`target-feature=+crt-static` in `.cargo/config.toml`), so it runs on Windows 10/11 without the Visual C++ Redistributable.

## Run

Windows: double-click the exe. While developing:

```powershell
cargo run --release
```

### Linux (exact commands)

Standard desktop libraries are required (X11/Wayland). Example for Ubuntu/Debian:

```bash
sudo apt-get update
sudo apt-get install -y \
  libx11-dev libxcb1-dev libxcb-render0-dev libxcb-shape0-dev \
  libxcb-xfixes0-dev libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
  libgl1-mesa-dev pkg-config
cargo build --release
./target/release/phoenix-helper
```

On Fedora:

```bash
sudo dnf install libX11-devel libxkbcommon-devel wayland-devel mesa-libGL-devel
cargo build --release
./target/release/phoenix-helper
```

### macOS (exact commands)

```bash
xcode-select --install   # only if needed
cargo build --release
open target/release/phoenix-helper
```

> You do not need a brotli tool: the app decodes the archive itself with the `brotli` Rust crate.

## Usage

1. Open the app. The rows at the top show the current state.
2. If Sunbird is missing, click **Install Sunbird**.
3. Pick a version (Newest is selected by default), then click **Download and install <version>**.
4. A progress bar and spinner are shown while downloading.
5. When it finishes, click **Open with Sunbird**.

## Where are the files?

| What | Windows | Linux | macOS |
|---|---|---|---|
| Phoenix install | `%LOCALAPPDATA%\DiscordPhoenix\app` | `~/.local/opt/discord-phoenix` | `~/Applications` (`.app`) |
| Sunbird | `%LOCALAPPDATA%\Sunbird\sunbird.exe` | `~/.local/share/sunbird/sunbird` | `Sunbird.app` |
| Sunbird data | `%LOCALAPPDATA%\DiscordPhoenix\sunbird` | `~/.local/share/sunbird` | `~/Library/Application Support/Sunbird` |
| Log file | `%LOCALAPPDATA%\PhoenixHelper\phoenix-helper.log` | `~/.local/share/PhoenixHelper/phoenix-helper.log` | `~/Library/Application Support/PhoenixHelper/phoenix-helper.log` |

On Windows the old `app` folder is renamed to `app-<old version>-backup`; at most 2 backups are kept. No user data is deleted.

## Test mode (`PHOENIX_HELPER_HOME`)

To redirect every file operation to a temporary folder:

```powershell
$env:PHOENIX_HELPER_HOME = "$env:TEMP\phoenix-helper-test"
cargo run --release
```

In this mode Sunbird/Discord paths and the log file are placed under that folder, so the real installation is never touched. The footer shows a "Test mode" notice.

## Tests

```powershell
cargo test
```

32 unit tests cover path logic, tar path safety, backup rotation, all three platform layouts, the version-to-URL builder, the selector's default logic, shortcut classification (OK/WRONG/DUPLICATE/STALE), `.desktop` parsing, version comparison, version-source priority, plist parsing, update-state decisions, process-path matching, launch classification, discord.txt parsing, install listing and log rotation, using temporary folders only. Real-environment checks (reading the actual `Discord.exe`, a full network install) are marked ignored.

Real download + extraction + install test (downloads about 200 MB and installs only into a temp folder):

```powershell
cargo test full_install_from_network -- --ignored
```

The same for the "Update now" path, checking that the version readout changes:

```powershell
cargo test newest_update_changes_version_readout -- --ignored --nocapture
```

## Project layout

- `src/main.rs` — egui interface and state machine
- `src/install.rs` — download, SHA-256, brotli + tar, backup, install, Discord process
- `src/version.rs` — real installed-version detection (PE resource, markers, install record) and Discord install listing
- `src/update.rs` — update-check decisions and fetching
- `src/shortcut.rs` — canonical launcher shortcut and the Shortcuts manager (scan, classify, fix)
- `src/logging.rs` — persistent log file and OS "open" helper
- `src/paths.rs` — platform paths and `PHOENIX_HELPER_HOME`
- `src/sunbird.rs` — Sunbird detection, installation, launching, `discord.txt`
- `src/health.rs` — problem checks and repairs

## Known limitations

- On Linux and macOS the installed Phoenix version comes from the Sunbird marker or the app bundle; on Windows the `Discord.exe` PE version resource is used. If all of those are missing, Phoenix Helper's install record (written after each install) is used.
- New Sunbird versions are not checked automatically; the app installs Sunbird when it is missing (on Windows it opens the official installer exe).
- The Linux and macOS code paths are written and compiled in GitHub Actions, but were not tested by hand on real devices.
- Old Discord builds may disappear from the CDN (HTTP 403/404); if that happens, choose another version in the picker.
- Launch diagnostics only look at newly started processes: if Sunbird reuses an already running Discord, the app may report that nothing opened.
- The Sunbird target is whatever `discord.txt` contains; if that file is stale, the warning can be wrong until Sunbird rewrites it.
- There is no settings file; checks run again on every launch.
