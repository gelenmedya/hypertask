<img alt="HyperTask: a task manager for Windows whose window never hangs. Written in Rust. Drawn over a HyperTask window on its Processes tab" src="docs/readme/cover.png" width="100%">

<p align="center">
  <b>The task manager of <a href="https://github.com/gelenmedya/rustyfiles">rustyfiles</a>: a window that never hangs.</b><br>
  Processes, performance and services, read off the UI thread and drawn in rustyfiles' own look.<br>
  Written in Rust with GPUI, free and open source.
</p>

<table align="center">
  <tr>
    <td align="center" width="25%"><h3>1 call</h3>a second for every process<br><sub>no handle to any of them is needed</sub></td>
    <td align="center" width="25%"><h3>0.15 %</h3>CPU on the Processes tab<br><sub>average over a minute, 12 logical cores</sub></td>
    <td align="center" width="25%"><h3>58 MB</h3>private memory<br><sub>budget: 1 % CPU and 120 MB</sub></td>
    <td align="center" width="25%"><h3>3 s</h3>before stale data says so<br><sub>the status bar shows each pass's time</sub></td>
  </tr>
</table>

<p align="center">
  <a href="https://github.com/gelenmedya/hypertask/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/gelenmedya/hypertask?label=release&color=ff6a1a&labelColor=232326"></a>
  <img alt="Windows 10 and 11, x64 and ARM64" src="https://img.shields.io/badge/Windows_10_and_11-x64_%7C_ARM64-3d3d44?labelColor=232326">
  <a href="https://github.com/gelenmedya/rustyfiles"><img alt="A rustyfiles add-on" src="https://img.shields.io/badge/rustyfiles-add--on-3d3d44?labelColor=232326"></a>
  <a href="LICENSE"><img alt="MIT license" src="https://img.shields.io/badge/license-MIT-3d3d44?labelColor=232326"></a>
</p>

<p align="center">
  <a href="#install"><img alt="Install from rustyfiles" src="https://img.shields.io/badge/Install_from_rustyfiles-FF6A1A?style=for-the-badge&logo=windows11&logoColor=white"></a>
  <a href="https://github.com/gelenmedya/hypertask/releases/latest"><img alt="Download the zip" src="https://img.shields.io/badge/Download_the_zip-232326?style=for-the-badge&logo=github&logoColor=white"></a>
</p>

## A window that never hangs

Windows' Task Manager can stop responding when the machine is under heavy load, which is usually when you open it.
HyperTask keeps every slow call off the thread that draws the window.

- **The collector is a thread of its own** (`src/collector.rs`). Once a second it reads every process with one
  `NtQuerySystemInformation(SystemProcessInformation)` call (`src/win/sysproc.rs`) and publishes an immutable
  snapshot. That call needs no handle to any process, so services and elevated programs still show their CPU and
  memory; only the program's path needs `OpenProcess`, and it is read once per process.
- **The window only draws snapshots.** It never asks the system anything while it renders. The channel holds a single
  snapshot: when the window falls behind, new ones replace the old instead of queuing, so it always catches up to
  fresh data.
- **Blocking calls** (ending a process, opening Explorer, the UAC prompt) each run on a short-lived thread
  (`src/blocking.rs`), and the window awaits the result. A call that hangs ties up only its own thread.
- **Icons** load on their own worker (`src/icons.rs`). A slow file holds up only the icon queue.
- **Stalls are shown.** The status bar says how long each collection pass took, and when the data is more than 3 s
  old it says that too.

**What it costs**, measured on the release build with the Processes tab open, 12 logical cores, sampled once a second
for 60 s after a 30 s warm-up: 0.15 % CPU on average (0.26 % at most) and 58 MB of private memory. The budget is 1 %
CPU and 120 MB.

## Processes

- One table with icon, name, PID, CPU, memory (private working set), I/O, GPU (the process's busiest engine) and
  network. Click a column header to sort; the CPU, memory and I/O headers carry the machine's total above the name.
- A busy cell is filled, as in Windows 11's Task Manager: pale yellow for a little load, deepening through orange
  towards red (full at 25 % CPU, 15 % of RAM, 20 MB/s of I/O). The number keeps the text colour.
- **By type** (the default, as in Windows 11): Apps (programs with a window you can switch to), Background processes
  and Windows processes, each program under its own name from its version resource, its processes folded into one
  row that adds them up. **List** and **Tree** show every process by its file name.
- Search by name or PID prefix.
- End a process, a whole app or a process tree, always after a confirmation; <kbd>Delete</kbd> ends the selected
  process. Before ending anything, the PID is checked against the process's creation time, so a PID that was reused
  since the snapshot is never ended by mistake. Critical system processes and HyperTask itself are refused.
- **Efficiency mode**, as in Windows 11: EcoQoS and the idle priority class for a process or every process of an app,
  marked with a green leaf. Windows 10 can set it but not report it, so there the leaf follows the idle priority
  class.
- Open file location, Search online (Bing, as Task Manager does) and the program file's Properties, from the context
  menu.
- When access is denied, the message says administrator rights are needed; **Run as administrator** at the bottom of
  the sidebar restarts HyperTask elevated.

I/O counts reads and writes through files, devices and pipes, not only the disk, and its header's tooltip says so:
disk-only counters need administrator rights and are not read yet.

The Network column counts each process's traffic from an ETW session on the Microsoft-Windows-Kernel-Network
provider (TCP and UDP, IPv4 and IPv6), as Resource Monitor does (`src/win/netetw.rs`). Traffic that never leaves the
machine is left out, as the adapters leave it out. The session needs administrator rights: unelevated, the column
shows `—` and its header says to restart as administrator, while the header's total, the whole machine's, is known
either way. The session stops when the window closes, and one left behind by a crash is stopped at the next start.

## Performance

The tab shows every device at once, each with its last 60 seconds as a chart that glides one step left after each new
point, as Task Manager's charts do. Click a panel, or its card in the sidebar, to open it full width with its details;
click again or press <kbd>Esc</kbd> to close it. Each physical disk has its own card and panel: "Disk 1 (C:)" with its
model, active time, read and write speed, response time, capacity, type and whether Windows is on it.

The numbers are the performance counters Windows' own Task Manager reads, all available without administrator rights
(`src/win/pdh.rs`). Committed and cached memory come from `GetPerformanceInfo`. Disk and network charts scale to the
nearest 1, 2 or 5 × 10ⁿ above the minute's peak. A value that can't be read yet (a rate needs two samples) shows `—`,
and a machine without GPU counters says "No data" on the GPU panel.

Beside the charts the panels say what the machine is, read once in the background (`src/win/hwinfo.rs`): the
processor's name, base speed, sockets, cores, logical processors, virtualization and caches; installed memory, its
speed, slots used and form factor (from SMBIOS); each graphics adapter with its memory and driver version (DXGI); the
network connection with its adapter, type, link speed and addresses; each disk with its model, type (SSD, HDD, NVMe,
USB), capacity and drive letters.

## Services

The tab lists every service with its name, process, description, state and group (the svchost group from its command
line), as Task Manager does. You can search it by name, description or PID, sort it by any column, start, stop or
restart a service, open `services.msc`, or use Search online. The list is read every 3 s, and only while the tab is
shown. Changing a service usually needs administrator rights, and the error says so.

## Connections

Every TCP and UDP endpoint on the machine, with its owning process, local and remote address and (for TCP) state,
read from the IP Helper owner tables: what `netstat -ano` shows, with the process name filled in from the collector's
snapshots where it can be read. Searchable by port, address, process name or PID and sortable by any column; Search
online from the context menu looks the process up on the web. The list is read on a background thread every 3 s, and
only while the tab is shown. It is read-only: closing a connection needs administrator rights, so no close button is
offered yet.

**Startup apps** is not built yet. It will read and switch startup entries through the crate rustyfiles is splitting
out of its shell runner ([gelenmedya/rustyfiles#1156](https://github.com/gelenmedya/rustyfiles/issues/1156)), so both
read the same places.

## One look with rustyfiles

HyperTask has no theme of its own. It reads rustyfiles' `settings.toml` (`theme`, `accent_color`,
`backdrop`, `theme_folder`) and the theme folder's `theme.toml`, read-only, and follows changes within about 2 s.
The Windows accent colour is used unless rustyfiles sets its own; a broken file keeps the previous look. Windows 10 has
no Mica, so there the window is opaque. The charts' glide follows rustyfiles' Settings › Appearance › Animations (on,
off, or Windows' own animation effects with "system"); it redraws at 30 frames a second only while it moves.

rustyfiles starts the add-on with `--theme` (`system`, `light`, `dark` or `black`) and `--lang` (its language
setting). `--theme` colours the first frame and stands in when `settings.toml` can't be found, as with a portable copy
that keeps its settings elsewhere; when the file is there, the file wins. Without `--lang`, Windows' display language
is used, and a missing text falls back to English.

The settings are looked for in `%APPDATA%\rustyfiles`. Set `RUSTYFILES_CONFIG_DIR` to point HyperTask (and a test copy
of rustyfiles) at another folder, so trying a theme never touches your real settings.

HyperTask remembers one thing of its own: the Processes tab's view (By type, List or Tree) and the column it is
sorted by, in `%APPDATA%\hypertask\state.toml`. Set `HYPERTASK_CONFIG_DIR` to keep that file somewhere else.

**One window.** A second start brings the running window forward, restoring it if it is minimized, and exits, so the
Dock can start the add-on again and again. The first instance owns a named pipe,
`\\.\pipe\rustyfiles-hypertask-<user SID>`, that only the same user and SYSTEM can open and no remote client can
reach; its medium integrity label lets an unelevated start reach an instance running as administrator. If the pipe
can't be set up, a window opens anyway. Run as administrator passes the language and theme on and starts the new
instance with `--after <pid>`, so it waits for the old window to close instead of handing the start back to it.

## Install

**From rustyfiles.** Open **Settings › Add-ons**, find **HyperTask** and click **Install**. It is downloaded from this
repository's releases for your processor, checked against the SHA-256 rustyfiles lists for it, and can be removed
from the same page at any time. **Open** on that page starts it with rustyfiles' theme and language. To have the Dock's
Task Manager (its right-click menu and Start) open HyperTask, turn on **Open HyperTask instead of Windows' Task
Manager** in rustyfiles' settings.

**Without rustyfiles.** Download `hypertask-<version>-x64.zip` (or `-arm64`) from the
[latest release](https://github.com/gelenmedya/hypertask/releases/latest), each with its `.sha256` beside it, unzip it
anywhere and run `hypertask.exe`. When rustyfiles' settings are there it still takes their look; without them it
follows Windows' light or dark mode and accent colour. This copy does not update itself.

## Keys

| Keys | Does |
|---|---|
| <kbd>Delete</kbd> | end the selected process, after a confirmation |
| <kbd>Esc</kbd> | close an opened Performance panel |
| hold <kbd>Ctrl</kbd> | keep the process rows in place while their numbers still change, as in Task Manager |

HyperTask can also open from anywhere, even while it is closed. Click **Shortcut key** at the bottom of the sidebar
and press Ctrl+Alt with a letter, a digit or F1 to F12. HyperTask then puts a `HyperTask.lnk` with those keys in your
Start menu, and Windows starts it (or brings the open window forward) when you press them. Nothing of HyperTask's runs
in the background for it. After an update moves the add-on to a new folder, the next start points the shortcut at the
new copy. **Remove** in the same dialog takes the shortcut out again.

## Languages

The texts are kept in rustyfiles' format, so its translation tools work on them: `t!("key")` in `src/text.rs`, the
English in `src/i18n_en.rs`, every key with its FNV-1a id in `locales/_source.json`, and one `locales/<code>.json`
(`{"<id>": "text"}`) per language. The keys are English for now; Turkish keys and the other languages are the
maintainer's ([gelenmedya/rustyfiles#1156](https://github.com/gelenmedya/rustyfiles/issues/1156)). Russian
(`ru-RU.json`) and Vietnamese (`vi-VN.json`) are there already.

## Build from source

You need Rust (stable) and the MSVC build tools.

```
git clone https://github.com/gelenmedya/hypertask
cd hypertask
cargo build --release
```

The program is `target\release\hypertask.exe`. `cargo test` runs the tests, and `cargo run` starts a debug build. CI
runs the tests and clippy and builds for x64 and ARM64 on every push; a tag makes the release zips with their SHA-256.

Want to send a change? [CONTRIBUTING.md](CONTRIBUTING.md) says what makes a pull request easy to take, and
[AGENTS.md](AGENTS.md) is the same for AI coding tools.

## License

[MIT](LICENSE)
