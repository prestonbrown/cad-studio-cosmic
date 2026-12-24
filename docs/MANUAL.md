# CAD Studio manual

CAD Studio turns a written description into a 3D-printable part. For installing and for where data is stored,
see the [README](../README.md).

## Contents

- [First start](#first-start)
- [The agent](#the-agent)
- [What the agent can do on your computer](#what-the-agent-can-do-on-your-computer)
- [Projects](#projects)
- [Writing a prompt](#writing-a-prompt)
- [While the agent works](#while-the-agent-works)
- [Changing parameters](#changing-parameters)
- [The 3D viewer](#the-3d-viewer)
- [Project settings](#project-settings)
- [Parts and the print plate](#parts-and-the-print-plate)
- [Animation](#animation)
- [The technical drawing](#the-technical-drawing)
- [Versions](#versions)
- [Printing and export](#printing-and-export)
- [Arranging the window](#arranging-the-window)
- [Settings](#settings)
- [Flatpak](#flatpak)
- [Keyboard reference](#keyboard-reference)
- [Command line](#command-line)
- [Troubleshooting](#troubleshooting)

## First start

A setup sheet asks how you print:

| Field | Choices |
|---|---|
| Printer type | FDM (filament), Multi-material FDM, Resin, SLS (powder) |
| Default printer | Optional. One set up in OrcaSlicer or Bambu Studio, or one you enter. See [Project settings](#the-printer). |
| Units | Millimeters, centimeters, meters, inches |

![The setup sheet asking for printer type, default printer and units](images/setup.png)

Click **Continue**. You can change all three later in Settings.

CAD Studio then looks for its Python environment. If there is none, it offers to install one with build123d,
matplotlib and numpy. The installation downloads about 200 MB from PyPI and takes about 750 MB on disk, in
`~/.local/share/cad-studio/venv`. CAD Studio needs a build123d older than 0.14 and installs one.

- With [`uv`](https://docs.astral.sh/uv/) installed, the environment uses Python 3.12, which `uv` downloads if
  you do not have it.
- Without `uv`, you need Python 3.10 to 3.13 with the `venv` module.

**Show Details** shows the installer's output. **Later** closes the sheet; building models stays unavailable
until the environment is installed.

## The agent

CAD Studio does not include a model. It runs a coding agent that is installed on your computer, signed in with
your own account:

| Agent | Install | Sign in |
|---|---|---|
| Claude Code (the default) | `curl -fsSL https://claude.ai/install.sh \| bash` | run `claude` |
| Codex | `npm install -g @openai/codex` | `codex login` |
| Gemini CLI | `npm install -g @google/gemini-cli` | with its own command |
| Another agent that speaks the Agent Client Protocol | as its maker describes | with its own command |

Pick the agent in **Settings > Agent**. Claude Code and Codex have their own entries. The others are under
**ACP agent**, with presets for Gemini CLI and for two adapters that run Claude Code and Codex through `npx`
(these need Node.js, and `npx` downloads the adapter from npm).

![The Agent tab of Settings: executable, version, model, effort and Restricted Bash](images/settings-agent.png)

### What is sent

Each message goes to the agent, and from there to its maker's service:

- what you type, and the chat so far;
- the files you attach: Codex gets images with the message, and other files are sent when the agent reads them;
- instructions describing how to write the model, with the project folder's name, your units, printer type
  and printer model, and the path of the app's Python, which contains your user name;
- for a project with its own printer: that printer's name, bed, height, nozzles, filament types and how many
  filaments it loads;
- the Python package versions, and the names of the files in the project's `output/` and `references/`;
- whatever the agent reads while it works, including `model.py` and error messages;
- what the agent adds itself, such as the project's path and your operating system.

### What it costs

Each message uses your plan or credit with that service. So do the buttons that write a message for you: the
examples in an empty chat, **Create animation** and **Ask the agent to fix it**. Sliders and **Build Model** do
not use the agent.

Claude Code also gets one kind of request you did not type. When a conversation has grown past 150,000 tokens
and has been idle for 55 minutes, CAD Studio asks Claude Code to compact it, so that your next message costs
less. This happens while the project is open, or as soon as you open it again.

## What the agent can do on your computer

The agent is a program running as you. How far it can go depends on which one you use.

| Agent | Commands and files |
|---|---|
| Claude Code | Runs commands and edits files without asking. It is told to stay in the project folder, but nothing enforces that. |
| Claude Code with **Restricted Bash** | Runs only the app's Python, commands that read files (such as `ls` and `cat`) and, in the project folder, commands that change files (such as `cp`, `mv` and `rm`). This is not a sandbox: Python can do anything you can. |
| Codex | Runs without asking, in Codex's sandbox: its commands can write only in the project folder and the temporary folders, and have no network access. They can read your other files. |
| ACP agent | Follows its own rules. When it asks for permission, CAD Studio shows you the question. It may do some things without asking. |

Only open project folders from people you trust. The app runs the project's `model.py` as you when you build or
move a slider, and Claude Code runs the hooks and MCP servers that a project folder's own `.claude/` and
`.mcp.json` set up.

## Projects

A project is a folder. The welcome window creates one or opens one, and lists recent projects. Right-click a
recent project to open it, show it in Files or remove it from the list.

![The welcome window: Create New Project, Open Existing Project and three recent projects](images/welcome.png)

Each project has its own window. To open another, start CAD Studio again and choose it in the welcome window.
Closing a window stops that project's agent and leaves the others working. Ctrl+Q closes them all, and asks first
while one is working.

To create a project, click **Create New Project…**, type a name, click **Next** and choose where the folder
goes. The name cannot start with a period or contain `/` or `:`.

| In the folder | What it is |
|---|---|
| `model.py` | The build123d script that makes the part |
| `output/` | 3MF, STL, STEP, print plates, drawings |
| `references/` | Copies of the files you attached |
| `.cadstudio/` | Chat, versions and the agent's raw logs |

`.cadstudio/` holds your conversation. Leave it out if you share the folder and want the chat kept private. The
folder layout is the one the macOS cad-studio uses.

## Writing a prompt

Type in the box under the chat and press Enter. Shift+Enter starts a new line. An empty chat offers four
examples to click.

Say what the part is for and give the sizes that matter:

- "A wall hook for a 25 mm rail, holding 2 kg, with two countersunk M4 screws."
- "Make the walls 3 mm and add a 6 mm cable hole on the left side."
- "Split it into a base and a lid that snaps on."

The agent writes or changes `model.py`, runs it, and the model and drawing appear. For parts that move, ask for
an animation.

To attach reference images or files, click the paperclip, drop them on the chat, or press Ctrl+V with files or
an image on the clipboard. Sketches, photos, PDFs, STEP, STL and 3MF files are useful. A message with only
attachments asks for a model based on them.

## While the agent works

The chat shows the agent's text and each step it takes. Open a step to see its input and output.

You can keep typing. Messages sent during a turn are queued and go out together as one when the turn ends.
Remove a queued message with its cross.

To stop, click the stop button, or press Escape or Ctrl+period. Stopping, or an error, holds the queue: click
**Send now**, or type the next message and the queued ones go with it.

An ACP agent may ask permission before an action. The turn waits until you answer.

![An agent asking permission to run a command, with a queued message below](images/permission.png)

## Changing parameters

The **Parameters** card over the model lists the numbers at the top of `model.py`. Drag a slider and release
it, or click the value and type one. The app rewrites the line in `model.py` and rebuilds without the agent. A
value that was a whole number stays whole while you drag.

The same build runs with **Model > Build Model**, Ctrl+B or the play button, for example after you edit
`model.py` in your own editor.

If the script fails, the chat says so. **Details** shows the error and **Ask the agent to fix it** sends it to
the agent.

![A failed build in the chat, with a button to ask the agent to fix it](images/build-error.png)

## The 3D viewer

| To | Do |
|---|---|
| Orbit | Drag |
| Pan | Right-drag, middle-drag, or Shift or Alt with drag or scroll |
| Zoom | Scroll |
| Fit the model | Ctrl+Shift+0, or F while the viewer has focus |

The bar under the model has, from the left:

- **Iso**, **Front**, **Top**, **Right** views;
- the grid and wireframe switches;
- **Measure**: click two points to read the distance and its X, Y and Z parts. Escape clears it;
- **Section**: cuts the model along X, Y or Z, with a slider for the position;
- **Animation**, or **Create animation** when a model of several parts has none;
- the model's size.

![The model cut open along X, with the axis buttons and position slider](images/section.png)

## Project settings

**Model > Project Settings…** holds the project's printer, a printer for each plate and the filament types. The
printer's name at the top left of the 3D view opens it too.

![Project settings: the printer, a printer for each plate and the filament types](images/project-settings.png)

### The printer

The list shows the printers set up in OrcaSlicer and Bambu Studio, your own presets first. For any other, choose
**Enter a printer…** and type its name, bed width and depth, print height and nozzle. **Filaments loaded at
once** goes from 1 to 16.

A new project starts with the default printer from Settings, else the printer you chose last. **Use the default
printer**, at the end of the list, takes the project's own printer away again.

Opening the list also reads the chosen printer's preset anew, so a change made in the slicer is taken over. If a
newer slicer keeps its presets in a form the app cannot read, the list and **Open in Slicer** say so.

The project's printer sets:

- the bed in the Plate view, unless a slicer project there was saved for its own;
- which parts are named as past the edge of the bed or too tall;
- what the agent designs for. With more than one filament it designs for several materials, unless the printer
  type in Settings is resin or SLS. Changing the printer is told to the agent with your next message;
- what **Open in Slicer** does.

When a plate has more colors than the printer loads filaments, the Plate view and **Open in Slicer** say so.
When each plate fits but not all of them with the same filaments, **Open in Slicer** says to change filaments
between plates. The file opens either way. A project you saved from a slicer has its own filaments and is not
checked.

### A printer for each plate

With several numbered plates, each can have a printer of its own. The others use the project's printer. Printers
too small for the plate, or loading too few filaments, are listed last under a heading that says so.

The Plate view checks each plate against its own printer.

### Filament types

The agent chooses a filament type for the project, and another for a color when the part needs it, such as TPU
for a gasket. **(design)** marks its choice.

- **Filament type** sets one type for every color.
- The rows under it set the type of one color. Each names the parts in that color.

Where neither you nor the agent chose, the default filament from Settings is used, else the printer's own.
Types can only differ between colors.

## Parts and the print plate

A model made of several pieces gets a **Parts** card with three views:

- **Assembled**: as the pieces fit together.
- **Exploded**: pulled apart, with a slider for the distance.
- **Plate**: as laid out for printing.

![The Plate view: the box and its lid lying side by side on the print bed](images/plate.png)

The eye hides a part and the link icon keeps it in its assembled place while the others move apart.
Double-click a part's name to show it alone.

### Several plates

The Plate view reads these files in `output/`:

- `plate.3mf`, then `plate-2.3mf`, `plate-3.3mf` and so on: one plate each.
- Any other 3MF saved as a project by Bambu Studio or OrcaSlicer, with all its plates. A project saved
  under a numbered name counts as one of these, and is not joined with the plates.

When there is more than one plate, the Parts card shows a list of plates under the three views. When there is
more than one file, a second list chooses the file; the numbered plates count as one. The app starts with the
first plate of the first slicer project, or with `plate.3mf` when there is none. A slicer project's plates are
drawn on the bed it was saved for. A large project takes a moment to appear. Colors painted on whole
triangles in the slicer show; finer painting shows in the part's own color.

Under the lists, the card names what would keep the plate in view from printing as drawn:

- a part past the edge of the bed (needs a bed, from the slicer project, the printer or the model);
- a part taller than the project's printer can print;
- a part floating above the bed or sinking into it;
- two parts overlapping, seen from above.

Solids that make one print, such as an inlay or raised letters in another color, count as one: they are not
named as overlapping or floating, and the project for Bambu Studio keeps them together.

Two parts filling the same space are named as overlapping. Not detected: a part drawn by mistake inside
another's outline, or resting on a part it should stand beside.

## Animation

When the model has a motion study (`output/animation.json`), the animation button plays it. Ask for one in the
chat, or click **Create animation** under a model of several parts.

![A lid lifting in an animation, with the timeline, speed and values](images/animation.png)

Drag the timeline to step through, choose a speed, and turn **Loop** on or off. Space plays and pauses while
the viewer has focus. Parts that do not move are drawn see-through. Colliding parts turn red and are listed in
the header.

The motion is computed by a script the agent wrote. Treat it as a sketch, not an engineering analysis.

## The technical drawing

The drawing pane shows the pages the script drew: the whole object, then one page per part.

- Choose a page from the list or with the arrows.
- Scroll to zoom and drag to move. Double-click or **Fit** shows the whole page.
- **Open in Viewer** opens the PDF in your PDF reader.

## Versions

Every turn or build that changes `model.py` is saved as a version. The clock button in the header lists them.
Click one to restore its script, its output files and the chat as it was.

Restoring replaces `model.py`, everything in `output/` and the chat, without asking. Later versions stay in the
list, so you can go back to them. Not kept: edits to `model.py` that you have not built, and messages sent after
the newest version.

![The version list with two versions](images/versions.png)

To compare without restoring, choose a version under **Compare with** in the Parameters card. Its shape is
drawn in orange and its values are shown beside the current ones.

## Printing and export

The buttons at the right of the header, also in the **Model** menu:

- **Show in Files** opens the project folder.
- **Export Package** writes a ZIP with `model.py` and everything in `output/`.
- **Open in Slicer** opens the file chosen in the Plate view, or the model when there is no plate.

If neither the project nor Settings has a printer, **Open in Slicer** asks which one the plates are for and keeps
the answer for the project. **Open Without a Printer** is kept too, until you choose one.

With a printer from OrcaSlicer or Bambu Studio, **Open in Slicer** opens that slicer. The numbered plates, even
a single one, open as one project set up for that printer, with the filament types chosen. Plates for different
printers open as one project for each printer, and a notice lists them. A slicer project of your own opens
unchanged. If the printer's slicer is not installed, the plain plate opens in the slicer from Settings and a
notice says so.

When the slicer has no preset of a filament type for the printer, a notice names the type and the printer's
default filament is used.

OrcaSlicer does not slice a plate whose filaments print at temperatures too far apart, such as PETG and TPU. A
notice names the two types. Put them on separate plates, or turn on **Remove mixed temperature restriction** in
OrcaSlicer's preferences.

Otherwise it uses the slicer chosen in Settings. With Bambu Studio chosen in Settings and a printer model it knows, opening `plate.3mf` or another numbered
plate opens all the numbered plates as one project, set up with that printer's default settings. The project is
kept in `.cadstudio/slicer/` in the project folder. If you save changes into it from the slicer, the app leaves
that file alone and writes a new one beside it, such as `name 2.3mf`.

If the slicer has not started after 10 seconds, a notice says so. A slow one still opens when it is ready; one
that fails after that does not open the file in another application.

STL and 3MF files are always in millimeters. Look over wall thickness, fit and orientation in your slicer
before printing.

## Arranging the window

**View > Layout** has four arrangements: chat on the left, on the right, at the bottom, or three columns. You
can also drag a pane by the grip in its corner, and drag the borders to resize. F9 hides the chat. The app
follows the COSMIC theme.

## Settings

Open with Ctrl+comma.

### General

| Setting | Default | What it does |
|---|---|---|
| New projects location | Documents, or your home folder without one | Where the folder chooser starts |
| Language | System Language | English, German, French or Italian. Applies at the next start. |
| Printer type, Default printer, Units | FDM, empty, millimeters | As in the setup sheet. The default printer is used by projects without a printer of their own. |
| Default filament | Printer's default | The filament type where neither the project nor the agent sets one |
| Slicer | System default | What **Open in Slicer** uses for a project without a printer: your desktop's application for 3MF files, or an installed application that opens them. If the chosen one is gone or does not start, the default is used. |

### Agent

| Setting | Default | What it does |
|---|---|---|
| Agent | Claude Code | Claude Code, Codex or an ACP agent. Open projects continue with the new one. |
| Custom path | Automatic | The agent's executable, if the app does not find it |
| Model | the agent's default | A model name the agent accepts |
| Effort | Agent default | Low, medium or high. Lower answers sooner. Claude Code and Codex. |
| Restricted Bash | off | Claude Code only. See [above](#what-the-agent-can-do-on-your-computer). |

For an ACP agent the tab has the preset, the command (for **Custom command**) and **Check**.

### Python

Shows the environment's interpreter and build123d version. **Check** tests it. **Reinstall…** deletes it and
installs it again.

### Advanced

| Setting | Default | What it does |
|---|---|---|
| Output format | stream-json (real time) | Claude Code only. `json` shows the reply only when it is complete. |
| Ignore the agent's personal configuration | on | Skips your Claude Code user settings, hooks, plugins and MCP servers, or Codex `config.toml`. Turn it off if signing in depends on them. |

## Flatpak

The Flatpak starts your agent, `uv` and Python on the host with `flatpak-spawn --host`. That needs the
`org.freedesktop.Flatpak` permission, which lets the app run any program as you, and it also has your home
folder. It is not a sandbox.

- Install the agent and `uv` or Python on the host. A Flatpak copy of them is not found.
- Keep projects inside your home folder.
- Settings and the Python environment are under `~/.var/app/net.brownhouse.CadStudio/`, separate from a `.deb`
  or source install.

If the permission has been removed, grant it again:

```sh
flatpak override --user --talk-name=org.freedesktop.Flatpak net.brownhouse.CadStudio
```

## Keyboard reference

Ctrl+? shows this list in the app.

| Keys | Action |
|---|---|
| Ctrl+N | New project |
| Ctrl+O | Open project |
| Ctrl+comma | Settings |
| Ctrl+? | Keyboard shortcuts |
| Ctrl+W | Close window |
| Ctrl+Q | Quit |
| F11 | Full screen |
| F9 | Show or hide the chat |
| Ctrl+1 | Go to the chat |
| Ctrl+2 | Go to the 3D viewer |
| Ctrl+3 | Go to the drawing |
| Ctrl+L | Write a message |
| Ctrl+Shift+1 | Isometric view |
| Ctrl+Shift+2 | Front view |
| Ctrl+Shift+3 | Top view |
| Ctrl+Shift+4 | Right view |
| Ctrl+Shift+0 | Fit the model |
| F | Fit the model, with the viewer focused |
| Ctrl+Shift+I | Show or hide parameters |
| Ctrl+= or Ctrl++ | Zoom the drawing in |
| Ctrl+- | Zoom the drawing out |
| Ctrl+0 | Drawing at actual size |
| Ctrl+B | Build the model |
| Escape | Stop, while the agent or a build is running |
| Ctrl+. | Stop |
| Ctrl+Shift+E | Export the package |
| Ctrl+Shift+R | Show in Files |
| Space | Play or pause the animation, with the viewer focused |
| Escape | Clear the measurement, with the viewer focused |
| Enter | Send the message, or confirm a dialog |
| Shift+Enter | New line in a message |
| Ctrl+V | Paste text or attach files |

## Command line

`cad-studio` starts the app.

| Option | What it does |
|---|---|
| `-h`, `--help` | Lists the options |
| `-V`, `--version` | Prints the version |

Any other option prints an error and exits with status 2.

## Troubleshooting

### "Claude Code not found" or "Codex not found"

The app searched your login shell's `PATH` and the usual install folders. Install the agent with one of the
commands on the sheet, or type its path in **Executable path** and click **Check**.

### "... isn't signed in"

Run the command the message names (`claude`, or `codex login`) in a terminal and sign in, then send again. If
you sign in through your own settings, such as `apiKeyHelper`, turn off **Ignore the agent's personal
configuration**.

### An ACP agent does not start

The chat says why. A message that the program "was not found" means it is not on your `PATH`; the two adapter
presets need Node.js. The app gives the agent 30 seconds to answer when it starts, which can be too short while
`npx` downloads an adapter for the first time: send the message again. **Settings > Agent > Check** tests only
that the program is installed.

### "Neither uv nor Python 3.10–3.13 was found"

Install `uv`, or a Python in that range, then use **Settings > Python > Reinstall…**. On Debian and Ubuntu the
`venv` module is in the `python3-venv` package.

### "The Python environment has build123d X, which CAD Studio can't use yet. Install it again to get a version that works."

Click **Install** on the setup sheet. It deletes the environment and installs a new one with an older
build123d. Until then you cannot build models or send messages. If you closed the sheet, use
**Settings > Python > Reinstall…**. Your projects are not changed.

### The build123d installation fails, or "build123d or matplotlib can't be imported"

Open **Show Details** for the installer's message. Check your network connection and free disk space, then use
**Settings > Python > Reinstall…**.

### "model.py failed to build"

Open **Details** in the chat, then **Ask the agent to fix it**. You can also restore an earlier version.

### "Export failed"

The export needs `/usr/bin/zip`. Install your distribution's `zip` package and check that the destination is
writable.

### "The settings file cannot be read, so changes are not saved"

`~/.config/cad-studio/settings.json` is damaged. Fix or delete it. The reason is printed to the terminal when
you start `cad-studio` from one.

### "Missing output files" or a drawing does not appear

The agent did not finish writing the outputs. Ask it in the chat to produce them.

### Reporting a problem

Each agent turn is logged in the project's `.cadstudio/logs/`. A log contains your conversation, so read it
before you attach it to an [issue](https://github.com/prestonbrown/cad-studio-cosmic/issues).
