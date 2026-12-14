# Building and testing Cadence

Use a clean clone with Git, Rust 1.95.0, CMake, Python 3.12 and uv 0.11.8. Run commands from the repository root. The first build downloads dependencies and runtime components. Keep credentials and personal models outside Git.

## Platform prerequisites

- **Apple Silicon** uses the aarch64-apple-darwin target and Xcode 26 with its command-line tools and Metal toolchain. Build and test on a Mac with access to Metal. The Apple speech helper requires macOS 26 to run.
- **Windows x64** uses x86_64-pc-windows-msvc, Visual Studio C++ Build Tools, Windows SDK, Git Bash, 7-Zip and NSIS. Put their tools and Python on PATH. Use a short build directory such as `export CARGO_TARGET_DIR=C:/t` in Git Bash.
- **Linux x64** uses x86_64-unknown-linux-gnu. The packaging job targets Ubuntu 24.04 with GCC 13, dpkg and the following dependencies.

```sh
sudo apt-get install build-essential cmake pkg-config libgtk-3-dev libayatana-appindicator3-dev \
  libxdo-dev libasound2-dev libx11-dev libxkbcommon-dev libssl-dev
```

## Tests

```sh
uv sync --locked --extra dev --extra phone
uv run --locked --extra dev --extra phone python -m pytest -q
uv run --locked --extra dev --extra phone python -m unittest discover -s desktop/scripts -p 'test_*.py'
cargo build --locked -p cadence-desktop -p cadence-mcp -p cadence-gguf
cargo test --locked -p cadence-mcp
cargo test --locked -p cadence-desktop --lib insert::tests
cargo test --locked -p cadence-desktop --lib settings::tests
```

For the full Apple Silicon suite, use the virtual environment for the Python fake host.

```sh
export PATH="$PWD/.venv/bin:$PATH"
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
swift test --package-path apple
```

The default Python run excludes model tests. To run them separately use `uv run --locked --extra dev --extra mlx python -m pytest -m models -rs` on Apple Silicon after provisioning the relevant weights and fixtures. Check skip messages. Q3 release-host tests and the Python Q4 reference have different prerequisites. Some Rust model smoke tests also return early if no weights are available. Run the host replay below to establish model coverage.

## Packages

Install the packaging CLI once with `cargo install cargo-packager --version 0.11.8 --locked`. Choose one packaging command.

| Target | Command |
| --- | --- |
| Apple Silicon | `bash desktop/scripts/release.sh app,dmg` |
| Windows x64 | `bash desktop/scripts/release.sh nsis` |
| Linux x64 | `bash desktop/scripts/release.sh deb` |

Find packages in `$CARGO_TARGET_DIR/release/packages` or `target/release/packages`. Run `shasum -a 256 -c *.sha256` on Mac or `sha256sum -c *.sha256` on Linux there. Check the build JSON for the expected commit, target, signing state and clean checkout. On Windows compare `Get-FileHash -Algorithm SHA256` for each listed file.

Mac builds default to ad hoc signatures. Leave CADENCE_SIGN_IDENTITY and CADENCE_NOTARY_PROFILE unset for local work. Supplying both with a Developer ID Application identity and a configured notary profile makes the script submit the DMG to Apple's notary service. Use only for an authorized distribution build. Tag jobs create drafts. A digest checks integrity against the recorded bytes and carries no independent publisher guarantee.

Open the packaged build in a disposable test profile and follow the [setup steps](README.md#first-dictation). Development binaries look for models in the checkout and hosts under target/release. Installed builds use the config directory. Never commit downloaded weights, test audio, private profiles or credentials.

## Measurements

- Run `uv run --locked python -m bench.quality --engines nano-q3 nano-q4-gguf apple-speech --cache data/fleurs --writing --quiet --hosts target/release/packages/Cadence.app/Contents/MacOS` on a provisioned Mac. Supply cached English FLEURS en.npz and at least 50 clips, or use `--n 0` for silence and synthetic prompts alone. Use `--q3` and `--gguf` for nondefault weight directories. The runner checks file hashes and records per-clip scores in results/verified/quality.json.
- For public host measurements, `uv run --locked python -m bench.public_bench --model models/nano-q3` streams the named datasets. Run `uv run --locked python -m bench.render_charts`, then repeat with `--check`. Preserve the full JSON with each chart. Do not mix these known-language verbatim scores with default product results.
- For field testing, use a dedicated Mac account and test applications only. Configure BlackHole 2ch as the input, Hold with Alt+Space, microphone and Accessibility access, and the installed build in /Applications. With Cadence closed, run `uv run --locked --with sounddevice python -m bench.e2e.run --selftest` and then use `--apps cadence --sets fleurs --n 10` instead of `--selftest`. Quit Cadence before repeating with `--decoy`. The helper uses two disposable fields. Review anomalous changes and verify that the engine actually completed before treating no-write observations as expected. Never count a stand-in as an installed run.

## Uninstall and data

Disable launch at login, quit the app, then remove the app bundle, uninstall the Windows package or remove the Linux package named cadence. Remove any optional MCP integration you installed. Preserve data you want to keep before removing local settings, history, voice profile or models. The directory is `~/Library/Application Support/dev.cadence.desktop` on Mac, `%APPDATA%\dev.cadence.desktop` on Windows, or `$XDG_CONFIG_HOME/dev.cadence.desktop` on Linux (defaults to `~/.config/dev.cadence.desktop`). Independent backups, client copies and clipboard history have separate lifetimes.

Keep changes focused. Include reproduction steps using synthetic data, relevant tests, the exact target and any untested hardware. Follow [SECURITY.md](SECURITY.md) for sensitive findings.
