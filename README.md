<p align="center"><img src="icons/128x128.png" width="88" height="88" alt="Netnut Rotator icon"></p>

# Netnut Rotator

Netnut Rotator keeps a pool of **Codex accounts on 9Router** ready to serve requests. It runs in your system tray, replaces accounts when quota runs low, and shows why the pool changed.

[Get a desktop build](#install) · [Connect 9Router](#quick-start) · [Rotation rules](#rotation-rules) · [Build from source](#build-from-source)

| Control center | Per-account quota history |
| :---: | :---: |
| <img src="docs/assets/overview.png" width="360" alt="Overview showing Codex RPM, active accounts, standby accounts, and remaining session quota"> | <img src="docs/assets/quota-history.png" width="300" alt="Account history showing separate 5-hour and weekly quota charts"> |

*Screenshots use sample data.*

## Install

Open a successful run of the [Desktop bundles workflow](https://github.com/Minhmice/netnut-rotator-rust/actions/workflows/desktop.yml) and download the artifact for your platform. These are **GitHub Actions artifacts**, not GitHub Releases. Each includes `SHA256SUMS`.

| Platform | Artifact | Installer |
| --- | --- | --- |
| macOS · Apple Silicon | `macos-arm64-dmg` | `Netnut-Rotator-macOS-arm64.dmg` |
| Windows · x64 | `windows-x64-nsis` | `Netnut-Rotator-Windows-x64-setup.exe` |

On Windows, setup can download the WebView2 bootstrapper if needed. The workflow does not configure code signing or notarization. If no artifact is available, [build from source](#build-from-source).

## Quick start

1. In 9Router, make sure your Codex connections are visible in the dashboard. Use **Round-robin** if you want traffic spread across active accounts; with **Fill-first**, extra active accounts may stay idle.
2. In your [local data directory](#configuration), create a `.env` file with the dashboard URL and password. Create the directory if it does not exist:

   ```dotenv
   NINEROUTER_URL=https://router.example.com
   NINEROUTER_PASSWORD='replace-with-your-dashboard-password'
   ```

   Use HTTPS for remote routers. HTTP is accepted only for loopback addresses, such as `http://127.0.0.1:20128`. Do not commit the `.env` file.
3. Launch Netnut Rotator. Open its tray panel and use **Refresh quota** to check the connection and account inventory. Rotation starts off for a new router; review the roster before turning it on with **Resume** or the tray’s **Rotation** item.
4. Pick a **manual target** or enable **Auto Scaling**. Both operate within a range of **2–8 active slots**. Use **Roster** to inspect or change individual accounts; use **Pulse** to view Codex RPM and rotation events.

## Rotation rules

| Situation | Automatic behavior |
| --- | --- |
| Choose a standby | Requires **5h > 20%** and **Weekly > 0%**. Highest Weekly remaining wins. Ties use manual priority, then remaining 5h quota, 5h reset time, and account ID. |
| Replace an active account | Considers replacement when 5h reaches its **5–10%** threshold, Weekly reaches **0%**, or a credential fault is confirmed. |
| Weekly is missing or invalid | Does not activate that standby. Missing Weekly alone does not remove an active account. |
| Handoff | Rechecks standby eligibility and observes the router after changes. Slot limits and pending requests can delay a handoff. |

Auto Scaling uses observed Codex RPM and pending requests to adjust the target. Turning an account off manually excludes it from automatic rotation until you turn it back on.

## Quota history

Open **Roster → account details → Quota history** to see **5h** and **Weekly** remaining quota on the same 0–100% scale. Choose **24h**, **7 days** (default), or **30 days**.

Rotator records the observations it already reads from the 9Router API, with no extra quota requests. History stays in local SQLite for up to 30 days and is loaded only for the account you open. A measured **0%** is shown as zero; unavailable readings are gaps, and quota resets break the line. History accumulates from the first poll with this feature. It does not import past quota or token usage from the 9Router database.

## Configuration

| Platform | Default data directory |
| --- | --- |
| macOS | `~/Library/Application Support/Netnut Rotator/` |
| Windows | `%LOCALAPPDATA%\Netnut Rotator\` |

The directory contains `state.sqlite3` and can contain the `.env` file. Set `NETNUT_DATA_DIR` to use a different directory. Credentials are read from the first configured source in this order:

1. File pointed to by `NETNUT_ENV_FILE`.
2. File path recorded in `router.env.path` inside the data directory.
3. Process environment (`NINEROUTER_URL` and `NINEROUTER_PASSWORD`).
4. `.env` inside the data directory.

If a higher-priority source is configured but invalid, fix that source; Rotator does not fall through to another. The dashboard password is not stored in SQLite. To run without opening the panel at startup, pass `--background` to the executable, or enable **Open at sign-in** from the tray menu.

## Build from source

Use stable Rust **1.94.1 or newer** and the native build tools for your OS. Run from the repository root:

```sh
cargo build --locked --release
cargo run --locked --release -- --background
```

The binary is `target/release/netnut-rotator-rust` (`.exe` on Windows). Installer packaging is defined in [the desktop workflow](.github/workflows/desktop.yml). Rust handles polling, rotation, and SQLite; Wry hosts the embedded HTML, CSS, and JavaScript panel. The app does not require Node.js to run.

```sh
cargo fmt --check
cargo test --locked --features desktop --tests
```

The [browser tests](tests/panel.test.mjs) require Node.js, plus Playwright and Chromium installed through the sibling `proxy-checker` checkout. Run them with `node --test tests/panel.test.mjs` when that checkout is available. For legacy rotation parity tooling, see [Offline policy parity](tools/parity/README.md).
