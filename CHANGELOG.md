# CAD Studio changelog

## 1.4.1 (2026-12-24)

- Open in Slicer keeps every setting of your own filament presets when a project uses two or more filaments. Settings that only one of them had were left out, and the slicer showed that preset as modified.

## 1.4.0 (2026-12-24)

- Project Settings, in the Model menu, holds the project's printer, a printer for each plate and the filament types.
- Give a plate its own printer. Open in Slicer then opens one slicer project for each printer, in that printer's slicer. Printers that fit the plate are listed first.
- The agent says which filament type each color prints in. Change it for all colors or for one, or set a default in Settings. Open in Slicer chooses those filaments.
- Open in Slicer says when two filaments on a plate print at temperatures too far apart for OrcaSlicer, such as PETG and TPU.
- Open in Slicer asks which printer to use when the project has none, and keeps the answer.
- The default printer in Settings is chosen from the printers set up in OrcaSlicer and Bambu Studio, or entered by hand.
- The Python helper ends when the app does, even after a crash.
- CAD Studio runs once, with a window for each project. Start it again for the welcome window and open the next project there. Two projects use about a third less memory than before.
- A project that is already open comes to the front when you choose it again.
- Quit asks first while the agent or a build is working.
- Closing one project from the dock or with Super+Q leaves the others open.
- Start CAD Studio after an update while the old version is still open, and the welcome window says to quit it first.
- The page menu of the drawings is no longer covered by its own hint.

## 1.2.1 (2026-12-24)

- Voice typing and input methods such as Fcitx work in the text fields.
- Escape closes an open menu. With the animation speed, drawing page or version compare menu open, it stopped the agent instead.
- The chat stays where it was when a window such as "Claude Code not found" opens or closes over it.
- Open in Slicer chooses a filament that fits the printer. For many Creality printers, such as the K2 Plus and K1C, OrcaSlicer showed the name of another filament.

## 1.2.0 (2026-12-24)

- The Plate view shows several plates: `plate-2.3mf`, `plate-3.3mf` and so on, and the plates of Bambu Studio and OrcaSlicer projects in `output/`. Choose one in the Parts card.
- Each project has its own printer. Choose it in the Parts card or when you create the project: one set up in OrcaSlicer or Bambu Studio, or one you enter by hand.
- The project's printer sets the bed in the Plate view and what the agent designs for. The Plate view names parts that are too tall for it.
- Set how many filaments the printer can load at once. A plate with more colors than that is named in the Plate view and by Open in Slicer.
- Open in Slicer uses the project's printer and its slicer, OrcaSlicer included.
- Choose the slicer that Open in Slicer uses otherwise, in Settings.
- A slicer that does not start is reported after 10 seconds, and Open in Slicer works again.
- Open in Slicer opens the file chosen in the Plate view.
- With Bambu Studio chosen and the printer model set, Open in Slicer opens all the numbered plates as one project. A project you have saved changes into is not overwritten.
- The Plate view names parts that are past the edge of the bed, above or below it, or overlapping.
- Colors painted on whole triangles in the slicer show in the Plate view.

## 1.1.0 (2026-12-23)

- Running out of graphics memory no longer closes the app in most cases. The model is drawn without smoothed edges, or a notice says that parts are missing until there is room again.
- The Done button in the component setup window is no longer cut off when Details is open.
- The package now includes the licenses of the libraries and fonts built into it.

## 1.0.4 (2026-12-22)

- Use Gemini CLI, or another agent that speaks the Agent Client Protocol, besides Claude Code and Codex. It may ask permission for an action, and you answer in the chat.
- Setup installs a version of build123d that CAD Studio works with. Environments made since December 4 may have a newer one, which can make drawings fail or slow. The app offers to replace it.
- New projects start in your home folder when there is no Documents folder.
- The message about a missing Python no longer suggests a macOS command.
- While a sheet such as Settings is open, keys no longer reach the window behind it.
- A Keyboard Shortcuts window (Ctrl+?), and About at the end of the View menu.
- `cad-studio --help`, a user manual and a man page.
- Fixed a possible crash when quitting.

## 1.0.3 (2026-12-19)

- Messages you queue while Claude Code or Codex is working are sent together when it finishes.
- After Stop or an error, the next message you send takes the queued ones with it.
- The setup text no longer calls your computer a Mac.

## 1.0.2 (2026-12-19)

- A Flatpak package.
- Builds no longer fail right after the app starts on a busy computer.
- When Claude Code, Codex or Python cannot start, the app says why.

## 1.0.1 (2026-12-18)

- Models rebuild faster.
- Sliders move smoothly instead of in steps of 1.
- Open Recent is a normal submenu.
- When the Python check fails, the setup window shows why.
- New app icon.

## 1.0.0 (2026-11-04)

- First release.
