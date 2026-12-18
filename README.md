# steam-optimizer

A Linux game launcher for Steam and Heroic games with an AI optimizer and
achievement tools.

- **Library:** installed Steam games, and Epic, GOG and Amazon games from
  Heroic Games Launcher.
- **Optimize:** an AI agent proposes the Proton build, launch options and
  edits to the game's own graphics config files for this PC. It runs inside
  a bubblewrap sandbox and only proposes: you review every change, apply
  what you tick (files are backed up first) and can undo each change.
- **Won't start?:** for a game that does not open, the app gathers the
  launcher's logs and the game's crash logs, and the AI proposes a fix
  (Proton build, launch options, a broken setting) to review and apply.
- **Monitor:** records play sessions with MangoHud and bases the next round
  on what was measured.
- **Achievements:** guides, an order to earn them in, a check of your save
  file, a pinned tracker and an unlock pop-up.

## Install

Download `steam-optimizer-linux-x86_64` from the
[latest release](https://github.com/AdamD2077/steam-optimizer/releases/latest),
then:

```bash
chmod +x steam-optimizer-linux-x86_64
```

```bash
./steam-optimizer-linux-x86_64
```

The release is built on Ubuntu 26.10 and needs glibc 2.43 or newer. On an
older system, build it from the source (below).

It needs `bubblewrap`, and for the AI features one of Claude Code, Codex or
Ollama, already installed and logged in.

## Update

Settings ➡ Version ➡ **Check for updates**, or:

```bash
./steam-optimizer-linux-x86_64 --update
```

The download is checked against the SHA-256 GitHub lists for it and must
start on your system before it replaces the program. The previous version
is kept next to it as a `.old` file.

## Build

Needs a stable Rust toolchain, 1.95 or newer (required by egui 0.38).

### Ubuntu

```bash
sudo apt install cargo rust-clippy bubblewrap libxkbcommon0 libwayland-client0 libegl1 libgl1
```

```bash
cargo build --release
```

```bash
./target/release/steam-optimizer
```

The window and OpenGL libraries are loaded at run time, so no `-dev` packages
are needed, and any Ubuntu desktop already has them. The Ubuntu `cargo`
package does not include Clippy; `rust-clippy` adds it.
If you use rustup instead, run `rustup component add clippy`.

### NixOS

```bash
nix develop
```

```bash
cargo run --release
```

`flake.nix` provides the toolchain and puts the Wayland, X11 and OpenGL
libraries on `LD_LIBRARY_PATH`. They are loaded at run time, so the binary
must be started from inside `nix develop` (or wrapped the same way).

### Checks

```bash
cargo test
```

```bash
cargo clippy --all-targets -- -D warnings
```

## Use

| Action | Mouse | Keyboard |
|---|---|---|
| Search | click the box | just start typing, or `/`, or `Ctrl+F` |
| Clear search | Clear button | `Esc` |
| Move between games | hover | arrow keys, `Home`, `End`, `Tab` |
| Open a game | click | `Enter` |
| Back to the library | "← Library", or the mouse back button | `Esc` |
| Switch page | tabs at the top | `Ctrl+1` Library, `Ctrl+2` My PC |
| Switch tab on a game page | Optimize, Monitor, Changes, Details | `Alt+1` to `Alt+4` |
| Reload library / rescan PC | Reload / Rescan button | `F5` |

Command line, useful for checking things without the window:

```bash
steam-optimizer --list
```

```bash
steam-optimizer --scan
```

Run the agent for one game and print its proposal. Nothing is applied:

```bash
steam-optimizer --propose 504230 performance
```

The same, based on the game's newest recorded session (see Monitor):

```bash
steam-optimizer --analyze 504230 performance
```

Save a picture of the window on a given page and quit (used to check the
interface while developing):

```bash
steam-optimizer --screenshot shot.png 504230 monitor
```

Summarise any MangoHud log:

```bash
steam-optimizer --log-stats ~/.local/share/steam-optimizer/mangohud/504230/some_log.csv
```

## Auto optimize

Open a game, pick a goal (**Fidelity** or **Performance**) in the header, and
click **Auto optimize** on the Optimize tab.

The header also has:

- **Target:** the frame rate to aim for in this game (each game keeps its
  own). "Auto" is the display's refresh
  rate; otherwise pick 30 to 240 fps. Once the target is held, the AI spends
  the remaining headroom on image quality instead of more frames.
- **Model:** which model the AI tool uses. "Default" is the tool's own
  choice; Claude Code offers `fable`, `opus`, `sonnet` and `haiku`, and
  "Other…" takes any model name the tool accepts (passed as `--model`).

Both are remembered in `~/.local/share/steam-optimizer/settings.json` and are
used by Monitor's Analyze and by `--propose` / `--analyze` as well. A run usually takes a few minutes and uses your
Claude Code or Codex subscription. The log shows what the agent is searching
and reading. When it finishes you get a proposal:

- **Proton version** and **Steam launch options**: each with a tick box, the
  value Steam has now, and a Copy button. See "Steam's own settings" below.
- **Config file changes**: one row per setting, each with a tick box and a
  diff of the file. Nothing is written until you click **Apply**. A row that
  can no longer be applied (for example because the file changed) says why
  and cannot be ticked.
- **In-game settings** the agent could not set from a file, its **sources**,
  and any **warnings**.

The last proposal for each game is kept and shown again when you reopen it.

## Monitor

Auto optimize works from research. Monitor works from how the game actually
ran on this PC:

1. On the game's **Monitor** tab, click **Turn on recording**. This adds
   `MANGOHUD_CONFIG=read_cfg,output_folder=…,autostart_log=1 mangohud` to the
   game's Steam launch options, keeping whatever was there. It is a Steam
   setting, so it goes through the same "Steam is running" choice, backup and
   Undo as any other. "Or set it in Steam yourself" shows the line to paste.
2. Play for a few minutes and quit the game. MangoHud writes one log per
   session to `~/.local/share/steam-optimizer/mangohud/<appid>/`. Your own
   MangoHud config still applies (`read_cfg`); the overlay looks as before.
3. Click **Refresh**. Each session shows its length, average fps, 1% and 0.1%
   lows, GPU and CPU load, GPU temperature and VRAM use.
4. Click **Analyze** on a session. The agent gets those numbers, a timeline
   of the session, and the settings that were in effect (launch options,
   Proton build, changes this app applied), and proposes the next round. It
   is reviewed and applied exactly like an Auto optimize proposal.
5. Play again and repeat until it runs the way you want. **Turn off** removes
   exactly what was added.

The agent never sees the raw log, only the summary the app works out from it.
Along with the session you pick, it gets the game's history: the other
recorded sessions and every change the app applied or you undid, in the
order they happened, so it can judge what each round did. To see exactly
what it is told: `steam-optimizer --session-report <appid>`.
Applying new launch options while logging is on keeps logging on.

Limits: a game that already sets its own `MANGOHUD_CONFIG` in its launch
options is left alone (add `output_folder` and `autostart_log=1` to it
yourself). Flatpak Steam cannot write to the log folder unless you give it
access. Logs larger than 64 MB are not read.

### AI backends

Only the tools found on `PATH` are offered. The app never handles API keys or
logins; log in to the tool once in a terminal.

| Backend | Command | Access |
|---|---|---|
| Claude Code | `claude -p --restricted` | Tools limited to Read, Glob, Grep, WebSearch and WebFetch; file access limited to the game's folders |
| Codex | `codex exec --sandbox read-only` | Read-only sandbox, live web search |

The Codex backend is written from Codex's source code and its event parser is
unit-tested, but it has **not been run against a real Codex yet**.

### Sandbox

Those limits are the CLI's own, so the app does not rely on them. Every run
is wrapped in [bubblewrap](https://github.com/containers/bubblewrap):

- the whole filesystem is read-only;
- your home folder is replaced by an empty one. Only these are put back: the
  game's folders (read-only), the CLI's program files (read-only), and the
  CLI's own login and state folder (`~/.claude`, or `~/.codex`), which it
  needs to write;
- `/tmp` and the runtime dir are private and empty; the agent gets its own
  process namespace and dies with the app;
- the network stays on, because the agent has to search the web.

So the agent can read the game's files and nothing else of yours, and cannot
change a single game file even if it ignores its instructions. All writes are
done by the app, after you click Apply. If bubblewrap is missing or cannot
start, the run is refused; the My PC page has an Install button for it.

### Anti-cheat

Before a run the app looks in the game's install folder for EasyAntiCheat,
BattlEye, EA AntiCheat, ACE, GameGuard, XIGNCODE, PunkBuster and similar, and
knows the common VAC games by appid. If anything is found, the game page shows
a warning, Auto optimize asks you to confirm first, and the agent is told to
keep to settings that are safe for a protected game. Detection goes by file
names, so "nothing found" is not a guarantee.

### Steam's own settings

Launch options live in `userdata/<account>/config/localconfig.vdf` and the
Proton version in `config/config.vdf`. Steam keeps both in memory and writes
them out when it exits, so the app only writes them while Steam is closed.
If Steam is running when you click Apply, you choose:

- **Close Steam and apply**: the app asks Steam to shut down, waits, writes
  the settings, then offers a **Start Steam** button; or
- **I'll set them myself**: nothing is written; use the Copy buttons.

The file is backed up first and the change gets an Undo like any other (Undo
also needs Steam closed). A Proton build that is not installed cannot be
selected. With more than one Steam account you pick whose launch options to
change. Launch options with shell operators, or that wrap the game without
`%command%`, are flagged.

### Applying and undoing

Before a file is edited, the original is copied to
`~/.local/share/steam-optimizer/backups/<appid>/<timestamp>/`, and the change
is recorded in `changes.json`. The app refuses to edit:

- anything outside the game's folders (install folder, Proton prefix, its
  Steam `userdata` folder, and folders named after it under `~/.config` and
  `~/.local/share`), including through symlinks;
- programs, scripts, libraries, archives, saves, the Wine registry and media;
- files that are not small UTF-8 text;
- a file where the text to replace is missing or appears more than once.

**Undo** reverses just that one edit, so later changes to the same file are
kept. If the edited text is no longer there (the game rewrote the file), Undo
says so and offers to restore the whole file from the backup instead.

## What it reads

- **Steam installs:** `~/.steam/steam`, `~/.steam/root`, `~/.local/share/Steam`,
  the Flatpak folder (`~/.var/app/com.valvesoftware.Steam/...`) and the Snap
  folder. Symlinks to the same install are counted once.
- **Libraries:** every folder in `libraryfolders.vdf`.
- **Games:** `steamapps/appmanifest_*.acf`. Proton builds, Steam Linux
  Runtimes and Steamworks redistributables are hidden.
- **Cover art:** Steam's local `appcache/librarycache`. Nothing is downloaded.
  A game Steam has no cached cover for gets a placeholder with its initials.

## System scan

Saved to `~/.local/share/steam-optimizer/scan.json` (or under
`$XDG_DATA_HOME`). A value that cannot be detected is stored as `null`, never
guessed.

| Value | Source |
|---|---|
| CPU, RAM, kernel, distro | `/proc`, `/etc/os-release` |
| GPU, kernel driver, VRAM | `/sys/class/drm`; `lspci` for the name; `nvidia-smi` for Nvidia VRAM and driver version |
| Mesa and OpenGL strings | the app's own OpenGL context; Mesa's library file name when run with `--scan` |
| Session and compositor | `XDG_SESSION_TYPE`, `XDG_CURRENT_DESKTOP`, running processes |
| Displays | the first that answers: `niri msg`, `hyprctl`, `swaymsg`, `wlr-randr`, `kscreen-doctor`, `xrandr`, then `/sys/class/drm` (resolution only) |
| Proton builds | Steam's app manifests and every `compatibilitytools.d` |
| MangoHud, Gamescope, GameMode, Bubblewrap | `PATH` |

A tool that is missing (MangoHud, Gamescope, GameMode, Bubblewrap) gets an **Install**
button on the My PC page. It runs the distro's package manager (`apt-get`,
`dnf`, `pacman` or `zypper`) through `pkexec`, so the desktop's own password
dialog asks for permission, then rescans. If no dialog can be shown, the app
prints the command to run in a terminal instead. On NixOS it only explains
which option to add to your configuration.

Known gaps: Intel GPUs report no VRAM (they share system RAM). GNOME on
Wayland has no display tool of its own, so it is read through `xrandr`
(XWayland), which reports the right resolution but can misreport fractional
scaling.

## Layout

```
src/
  main.rs         command line and window start-up
  paths.rs        data directory, PATH lookup
  fmt.rs          sizes, dates, refresh rates
  steam/          VDF/ACF parser and writer, libraries, games, covers, Proton
                  builds, the folders that belong to a game, anti-cheat
                  detection, Steam's own config (launch options, Proton)
  sysinfo/        system scan (gpu.rs, display.rs)
  agent/          Backend trait, prompt, proposal schema, Claude Code and
                  Codex backends, shared process runner
  sandbox/        bubblewrap policy and command line
  backup/         validate, back up, apply, journal, undo, diff
  monitor/        MangoHud logging through launch options, log parser and
                  session statistics (log.rs), the report given to the agent
  install.rs      install optional tools through the package manager
  ui/             the terminal look: Home (terminal.rs), a game's Achievements
                  and path (term_game.rs), Optimize and its details
                  (optimize.rs), Settings (term_settings.rs), covers, My PC,
                  first-run setup, and the shared theme
```

## Later (designed for, not built)

- **Local LLM through Ollama:** another `agent::Backend`, with its own
  search, read and edit tools.
