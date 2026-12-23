# CAD Studio for COSMIC

CAD Studio turns a written description into a 3D-printable part, using a coding agent you already have (Claude
Code, Codex, or another agent that speaks the Agent Client Protocol). The agent writes a
[build123d](https://build123d.readthedocs.io) script, and the app runs it and shows the model, its parameters
and its technical drawing.

![CAD Studio with a holder for a breadboard and an ESP32 board in the 3D view, the chat that shaped it on the left, sliders for its dimensions, and its drawing on the right](docs/images/project.png)

It is a Rust port of [cad-studio](https://github.com/filippofinke/cad-studio) by Filippo Finke, for the
[COSMIC desktop](https://system76.com/cosmic). The [manual](docs/MANUAL.md) explains each task.

## What it does

- Builds and changes parts from chat messages, with images and files attached as references.
- Rebuilds the model when you move a parameter slider, without asking the agent.
- Shows the model in 3D with measuring, a section cut, separate parts, a print plate and animation.
- Shows the technical drawing, keeps a version history and compares versions.
- Exports a ZIP of the model files and opens the print plate in your slicer.
- Is available in English, German, French and Italian.

## Before you install

- An agent, installed and signed in on the same computer. The agent uses your account with its maker, and
  what you type and attach goes to that service. See [The agent](docs/MANUAL.md#the-agent).
- With Claude Code, the agent runs commands on your computer as you, without asking first. You can
  [restrict this](docs/MANUAL.md#what-the-agent-can-do-on-your-computer).
- On first start the app installs its own Python environment: about 200 MB to download, about 750 MB on disk.
  It uses [`uv`](https://docs.astral.sh/uv/) if present, otherwise Python 3.10 to 3.13 with `venv`.

## Install

Packages for x86_64 are on the [releases page](https://github.com/prestonbrown/cad-studio-cosmic/releases),
with `SHA256SUMS`.

| Package | Install |
|---|---|
| `.deb` | `sudo apt install ./cad-studio-cosmic_<version>_amd64.deb` |
| AppImage | `chmod +x CAD_Studio-<version>-x86_64.AppImage`, then run it. The ZIP export needs `zip`. |
| Flatpak | `flatpak install --user ./CAD_Studio-<version>-x86_64.flatpak` |
| `.tar.gz` | A `usr/` tree to unpack or repackage |

The Flatpak is not a sandbox: it starts your agent and Python on the host. See
[Flatpak](docs/MANUAL.md#flatpak).

## A short start

1. Pick your printer type and click **Continue**.
2. If the app offers to install its Python environment, click **Install**.
3. Click **Create New Project…**, name it and choose where its folder goes.
4. Type what you want, for example "a 40 × 40 × 3 mm L bracket with two M4 holes", and press Enter.

Ctrl+? lists every key. `cad-studio --help` lists the command line options.

## Where data is stored

| Where | What |
|---|---|
| Your project folder | `model.py`, `output/`, `references/`, and in `.cadstudio/` the chat, versions and agent logs |
| `~/.config/cad-studio/settings.json` | Settings |
| `~/.local/share/cad-studio/` | The Python environment |
| `~/.cache/cad-studio/` | Cached drawing views |
| `~/.config/cosmic/net.brownhouse.CadStudio/` | Recent projects and window state |

The Flatpak keeps the settings, the Python environment and the cache under
`~/.var/app/net.brownhouse.CadStudio/`.

## What it connects to

The app has no account, server or telemetry of its own. Network traffic comes from:

- your agent, which talks to its maker's service;
- the Python setup, which downloads build123d, matplotlib and numpy from PyPI (with `uv`, also Python 3.12
  if you do not have it);
- the two Agent Client Protocol adapters, which `npx` downloads from npm;
- links you click in the chat.

## Known limits

- Built and tested for COSMIC. x86_64 packages only.
- Needs a GPU driver with Vulkan or OpenGL.
- Model and drawing quality depends on the agent and model you use. Check dimensions before you print.
- STL and 3MF files are always in millimeters.

## Building

You need a Rust toolchain that supports edition 2024, [`just`](https://github.com/casey/just), `pkg-config`,
`cmake`, and the development packages for xkbcommon, Wayland, Vulkan, Fontconfig, FreeType, OpenSSL,
libinput, udev, libseat, GBM and EGL.

```sh
git clone https://github.com/prestonbrown/cad-studio-cosmic
cd cad-studio-cosmic
just install      # release build, installed into ~/.local
just uninstall    # removes what install added
cargo test --workspace
```

The packages are built by `scripts/package/build.sh` and `scripts/package/flatpak.sh`. The internals are
described in [docs/architecture.md](docs/architecture.md).

## License

MIT. See [LICENSE](LICENSE); the libraries and fonts built into the app are listed in
[THIRD-PARTY-LICENSES.md](THIRD-PARTY-LICENSES.md) (`scripts/gen-third-party.py` writes it). Filippo Finke's
copyright for the original cad-studio is kept, with the port's
added.

Not affiliated with Anthropic, OpenAI, Google or System76. COSMIC is a trademark of System76, Inc.
