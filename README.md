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
- Leak hints: a warning sign marks a process whose handle count is far beyond normal or keeps rising over the last
  ten minutes, a parent with an unusual number of live children (copies of its own program, such as a browser's tabs,
  and Windows' own hosts are not counted), or one of several idle leftovers of a program whose parent is gone. It is
  a hint, not a diagnosis: the sign's tooltip says what was seen, and ending the process (or not) stays the user's call.
- Remembered rules, per app: "Always use efficiency mode for this app" and a priority class (Idle … High; clicking
  the set one clears it) in the context menu. Rules live in `%APPDATA%\hypertask\rules.toml` (or
  `$HYPERTASK_CONFIG_DIR\rules.toml`), keyed by program file name, and the collector applies them to each new
  process of that app — and within a second to running ones when a rule changes. Rule efficiency wins over a rule
  priority, since efficiency mode sets the idle class itself. Removing a rule does not undo what it already set on
  a running process.
- Open file location, Search online and the program file's Properties from the context menu. To change where
  **Search online** looks up processes, services and startup apps, open **Task Manager and settings** in the
  title bar and choose **Search engine**. Pick Bing (the default), Google, DuckDuckGo or a custom web address
  with `{query}` where the search terms go, such as `https://example.com/search?q={query}`.
- "Who is using this file?" (context menu, for a program file) and dropping a file or folder onto the Processes
  tab both list, through the Restart Manager, the processes holding it open, without needing administrator
  rights; the dialog's End button ends the processes the user ticked, through the same guarded path as End
  task, and critical processes are left unticked. When HyperTask runs unelevated, processes of other users
  and elevated ones are not visible to it, so an empty answer can still miss them. A dropped folder is
  walked file by file up to 12,000 files and 15 seconds, junctions are not followed, and the dialog says
  when the walk stopped early.
- The Columns button in the toolbar lists the columns with a tick on those shown: the seven Task Manager has (Name,
  PID, CPU, Memory, I/O, GPU, Network) and eight optional ones from the snapshot (Threads, Handles, Commit, Page file,
  Page faults, Disk read, Disk write, Priority; a program's row adds its processes up, and Priority shows "—" where they
  differ). A column turned on comes last, and dragging its header moves it. The name stays first. HyperTask remembers
  the columns, their order and their widths between runs. A hidden column keeps its width. Reset columns restores the
  seven columns in their original order and at their usual widths. If the settings file has no names HyperTask knows,
  it uses the same seven (`procs/columns.rs`). A sort by a column that is turned off
  goes back to the name, so the arrow in the header always says how the rows are ordered. Every column sorts.
- The Now strip above the table: CPU, memory, disk, network and GPU as five tiles, each with its figure, a line of what
  it means (the processor's speed, memory used of the total, ...), its last minute flowing behind the text and the top
  of its scale in the corner. A click sorts the table by the tile's column (the disk by I/O). If that column was
  hidden, it returns at the end with its saved width. A second click, or the
  arrow in the tile's corner, opens the device on the Performance tab. A tile with a load of 80 % or more for 3 s turns
  amber, with a dot beside the figure, and goes back under 77 %. The strip folds away (a spring, 160 ms) when fewer
  than ten table rows would fit under it. Until Settings has the choice, `HYPERTASK_NOW_STRIP=auto|always|hidden` picks
  how it is shown. The strip's charts flow in the same mode as the Performance ones.
- Beside the CPU and memory figures of every row (and of each program's row, its processes added up) a small chart of
  the last 30 seconds, from the snapshots the table has seen. The memory one starts at the half minute's lowest, so a
  slow climb shows as a slope. They change once a second and do not flow. `HYPERTASK_SPARKLINES=off` hides them.
- Several rows can be selected: Ctrl+click adds or removes one, Shift+click takes the range from the last plain click
  (Ctrl+Shift adds it), Shift+Up and Shift+Down grow it, Ctrl+A takes all (not in the search box), Esc clears. The
  toolbar then shows how many are selected in place of the view switch, and End, End tree, Efficiency and Priority act on
  all of them; a right click inside the set does the same. A group and one of its own processes in the set count once.
  A batch leaves Windows' critical processes and HyperTask itself alone and says how many it skipped. gpui-kit's table
  keeps one selected row of its own; the set lives in the delegate (`select_on_modifier_click(false)`), the table's row
  following its cursor.
- The rows move (`src/procs/anim.rs`). A row that changes places slides from where it was (about 150 ms for a sort you
  chose, 240 ms when a refresh reorders), a new process fades in with a faint accent wash that lasts 0.9 s, and a
  process that ended stays a moment in its place, fading, before the rows under it close up. Only rows that go
  between two places on screen slide; the rest jump. The numbers always update. A refresh that would reorder the
  rows is held while the pointer is busy over the table (moving, or resting on a selected row): the rows keep their
  ranks, the status bar says "Sorting held", and they move once the pointer has rested 300 ms. Choosing a sort moves
  them at once. With rustyfiles' Animations off the rows simply jump, and a new row's wash holds and drops without
  fading. A table of rows costs more to draw than a chart, so the movement is drawn at 60 frames a second at most,
  and only while rows are moving.
- Priority (toolbar dropdown, the current class ticked): Low, Below normal, Normal, Above normal, High. Real-time is
  left out on purpose, as a program at that level can starve the whole interface. Same PID and creation-time check
  as ending.
- The inspector (`src/inspector`) is a drawer over the table's right edge: Enter or the button in the toolbar opens
  it, the cross or Esc (after the search and the selection) closes it. It is an overlay, so the columns never
  move when it opens; it comes in by a spring (about 200 ms, at once with Animations off). Drag its left edge to
  resize it, double-click the edge for the usual 340 px; whether it is open and how wide is kept. What it says
  follows the selection:
  - nothing selected: this PC, device by device (load now, the device's name once read, a few live figures); a
    click opens the device on the Performance tab, and Copy specs copies the full specs;
  - one process: its icon and name, the last half minute of its CPU and memory, then Identity (path, command line,
    owner, parent) and Resources (CPU, memory, private bytes, page file, read and write rates, GPU, network,
    handles, threads, page faults), and the actions row (End, End tree, Priority, Efficiency mode, Location,
    Search online, Copy details);
  - an application group: the totals of its processes and its members, the busiest first;
  - several rows: the totals of the processes they stand for (each once) and the batch actions.
  The command line and the owner are not in the snapshot, because Windows hands them out one process at a time
  (`NtQueryInformationProcess`, the process's token). They are read when a process is shown, on a thread of their
  own (`win/process.rs`, `inspector/details.rs`): at most three reads at once, one given up on after 5 s (shown as
  "Not available"; its place is free again), and 64 answers kept. The PID is checked against the creation time
  first, as for ending. While they are read the lines say "Reading…"; a copy waits for them instead of copying
  that. A protected or another user's process gives "Not available" unelevated. The handle count is the snapshot's
  (read every second), not a separate call. Ctrl+C copies the name (the names, for several rows), Ctrl+Shift+C
  the process details. The curves are the table cells' own 30 seconds, not a minute.
  For one process, **Analyze wait chain** asks Windows once which threads are blocked and flags any deadlock
  it reports. Click a linked PID to select the blocking process. Both the selected process and the link are
  checked against their creation times. Some waits require administrator rights. The read runs off the UI
  thread, times out after five seconds and shows up to 24 chains across the first 1,024 threads. Click the
  button again for a fresh reading.

The Network column counts each process's traffic from an ETW session on the Microsoft-Windows-Kernel-Network
provider (TCP and UDP send and receive, IPv4 and IPv6), as Resource Monitor does (`src/win/netetw.rs`). Traffic that
never leaves the machine (loopback, or between two of its own addresses) is left out, as the adapters leave it out.
Such a session needs administrator rights: unelevated the column shows `—` and its header says to restart as
administrator; the header's total, the whole machine's, is known either way. The session is stopped when the window
closes, and one left behind by a crash is stopped at the next start.
- When access is denied, the message says administrator rights are needed; **Standard** in the status bar restarts
  HyperTask as administrator.

I/O counts reads and writes through files, devices and pipes, not only the disk, and its header's tooltip says so:
disk-only counters need administrator rights and are not read yet.

The Network column counts each process's traffic from an ETW session on the Microsoft-Windows-Kernel-Network
provider (TCP and UDP, IPv4 and IPv6), as Resource Monitor does (`src/win/netetw.rs`). Traffic that never leaves the
machine is left out, as the adapters leave it out. The session needs administrator rights: unelevated, the column
shows `—` and its header says to restart as administrator, while the header's total, the whole machine's, is known
either way. The session stops when the window closes, and one left behind by a crash is stopped at the next start.

## Performance

The tab shows every device at once, each with its last 60 seconds as a chart that glides one step left after each new
point, as Task Manager's charts do. The hour is kept in memory, so a panel opened full width charts the whole hour.
Click a panel, or the arrow on its tile in the Processes tab's Now strip, to open it full width with its details; click again or press <kbd>Esc</kbd>
to close it. Each physical disk has its own panel: "Disk 1 (C:)" with its model, active time, read and write
speed, response time, capacity, type and whether Windows is on it — plus, when the drive reports it, its health:
Healthy/Failing, temperature, percentage of rated endurance used and available spare (NVMe), or reallocated sectors
(SMART). NVMe health is read only behind Microsoft's `stornvme` miniport; SMART for SATA drives needs administrator
rights and shows when HyperTask runs elevated.

Closing the window exits HyperTask by default. To keep the last hour of CPU, memory, disk, network and GPU usage
in memory, open **Task Manager and settings** in the title bar and turn on **Keep recording usage when the window closes**.
While the window is closed, HyperTask samples those counters once a second and shows a tray icon. Click it or start
HyperTask again to see the history. Right-click the icon for **Open HyperTask** and **Quit**. Quitting discards the
in-memory history. Process details and the separate power log are collected only with the window open.

Open the CPU panel and choose **Logical processors** to see the last minute of load on each processor. You can also
right-click the CPU card and choose **Change graph to**. Each graph uses the same 0–100% scale and updates once a
second. On hybrid CPUs, P marks performance cores, E efficiency cores and LP-E low-power efficiency cores. If Windows
uses multiple processor groups, each label shows the group and processor number. Hold <kbd>Ctrl</kbd> to pause the
graphs. HyperTask remembers the choice. **Overall utilization** is the default and always appears on the closed card.

The numbers are the performance counters Windows' own Task Manager reads, all available without administrator rights
(`src/win/pdh.rs`). Committed and cached memory come from `GetPerformanceInfo`. Disk and network charts scale to the
nearest 1, 2 or 5 × 10ⁿ above the peak of what each chart draws (the minute's for a minute chart, the hour's for an
opened panel). A value that can't be read yet (a rate needs two samples) shows `—`,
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

**Startup apps** is not built yet. It will read and switch startup entries through the crate rustyfiles is splitting
out of its shell runner ([gelenmedya/rustyfiles#1156](https://github.com/gelenmedya/rustyfiles/issues/1156)), so both
read the same places.

## One look with rustyfiles

HyperTask has no theme of its own. It reads rustyfiles' `settings.toml` (`theme`, `accent_color`,
`backdrop`, `theme_folder`) and the theme folder's `theme.toml`, read-only, and follows changes within about 2 s.
The Windows accent colour is used unless rustyfiles sets its own; a broken file keeps the previous look. Windows 10 has
no Mica, so there the window is opaque.

It follows one habit of the hand too: with "Hold the wheel to move the list" on in rustyfiles' Settings
(`middle_drag_scroll`), the wheel held and moved scrolls HyperTask's tables and pages as well.

rustyfiles starts the add-on with `--theme` (`system`, `light`, `dark` or `black`) and `--lang` (its language
setting). `--theme` colours the first frame and stands in when `settings.toml` can't be found, as with a portable copy
that keeps its settings elsewhere; when the file is there, the file wins. Without `--lang`, Windows' display language
is used, and a missing text falls back to English.

The settings are looked for in `%APPDATA%\rustyfiles`. Set `RUSTYFILES_CONFIG_DIR` to point HyperTask (and a test copy
of rustyfiles) at another folder, so trying a theme never touches your real settings.


**One window.** A second start brings the running window forward, restoring it if it is minimized, and exits, so the
Dock can start the add-on again and again. The first instance owns a named pipe,
`\\.\pipe\rustyfiles-hypertask-<user SID>`, that only the same user and SYSTEM can open and no remote client can
reach; its medium integrity label lets an unelevated start reach an instance running as administrator. If the pipe
can't be set up, a window opens anyway. Run as administrator passes the language and theme on and starts the new
instance with `--after <pid>`, so it waits for the old window to close instead of handing the start back to it.

## Motion

The charts flow: the line moves left at one step a second on a clock of its own and the newest point comes in at the
right edge just as the next one is due (so a chart shows the value of the second before; the number beside it is
the newest). Where the line is depends only on the time, not on how many frames were drawn, and a stalled collector
leaves it at its end. Each chart's curve is built into triangles once per sample and kept; a frame only moves the
kept triangles sideways. `src/motion` has the springs, easing curves and the clock (a step is at most 50 ms after a
stall) the other motions of the interface will use; every function there returns the end state at once with
animations off.

Four chart modes say how often a flowing chart is drawn: Smooth (every frame the display makes), Balanced (60 a
second, the default), Power saving (only when the line has moved a whole pixel) and Off (once per sample). rustyfiles'
Settings > Appearance > Animations (off, or "system" with Windows' animation effects off) forces Off. Until
HyperTask's own Settings page has the choice, `HYPERTASK_CHART_MODE=smooth|balanced|power|off` picks the mode. A
paused window (see the collector) holds its charts exactly where they are. Nothing is drawn while the window is
minimized or hidden.

Measured on the release build, Processes tab, window not in the foreground, 16 logical cores, 30 s after a 12 s
warm-up, one core = 100 %: Off 1.6 %, Power saving 1.9 %, Balanced 8.9 %, Smooth 33 %; the earlier 33 ms glide, which
moved the charts for a quarter of each second, 3.3 %; minimized 0.2 %. A debug build costs about the same, so the
time is GPUI's cost of drawing a window, not the chart code.

Those figures were taken while the sidebar still had five flowing device cards. The cards are gone and the Now strip
of the Processes tab (below) has five flowing tiles again; frames are asked for only on a page that has a chart (the
Processes tab with its strip open, and Performance), so Services and the rest draw nothing while idle. Release build,
Processes tab with the strip open, the table by type and by name, window not in front, 16 logical cores, 30 s after a
15 s warm-up, one core = 100 %: Balanced 10.3 %, Off 2.0 %; with the strip hidden 2.0 % in every mode. With the table
as a list sorted by CPU, where the rows reorder and slide a few times a second: Balanced 13.2 %, Off 7.4 %. The five
tiles cost about what the five cards did (the renderer rasterises each chart's two paths again every frame), so
Balanced is still over the 6 % that five flowing charts were to cost, and only a window with nothing moving meets the
idle budget.

## Empty, loading and failed lists

A list says what is going on instead of showing a bare table or one grey word (`src/empty.rs`, `src/skeleton.rs`).
Which of these a page shows is one pure function of facts about it (`empty::layout`), tested without a window:

- Waiting for the first data: nothing for the first 150 ms, so that a read that answers at once never flashes grey
  blocks, then a skeleton of rows with a faint sheen that crosses them every 1.4 s (still with Animations off), and the
  Performance panels get a block where the chart will be. After 10 s with nothing the skeleton stops (it is the one
  thing that draws frames while it waits) and the page says "Windows has not answered yet".
- A search that matches nothing: "No processes match ..." or "No services match ...", with a Clear search button.
- A source that fails: the Services list keeps its old rows with a strip above them that says why and has Try again, or,
  when it has none yet, shows the reason and Try again alone. A service read that has not answered in 8 s says it is
  slow; the page then goes on waiting for that one read (a hung call is never joined by a second), and recovers by
  itself when it answers. A failure belongs to its own page: Processes and Performance go on.
- A device with no counters (a machine without GPU counters) shows "No data" with an icon, and a page that is not
  built yet shows its icon and a line.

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

## Window and keys

The rail on the left has one entry per page, with its icon, name and Ctrl+number; it is 176 px wide, or 52 px with
icons only (the button at its top; the choice is kept). A window under 900 px wide collapses it on its own and one
under 720 px turns it into a bar along the bottom. Every entry takes the keyboard (Tab, then Enter or Space). The
window can't be made smaller than 520 x 420.

The status bar (24 px) has the process, thread and handle counts and the up time on the left; on the right, "Paused"
while Ctrl is held, the age of the numbers when they are stale, what a collection pass costs and what HyperTask itself
uses, and the permission it runs with ("Standard" restarts it as administrator when clicked).

| Keys | Does |
|---|---|
| Ctrl+1 to Ctrl+9 | the page in rail order (a number with no page yet does nothing) |
| Ctrl+Tab, Ctrl+Shift+Tab | the next and the previous page, wrapping around |
| Ctrl+F, / | the page's search box (a "/" typed in a text field stays a "/") |
| Ctrl+K | the command palette (below) |
| Esc | one layer off: the search text, then the search box's hold on the keyboard, then the selection (on Performance, the open panel) |
| Delete | ends the selected process (never while a text field has the keyboard) |
| hold Ctrl | pauses the numbers while Ctrl is down, after 0.3 s so that a shortcut doesn't flicker them; the charts stand still too, and what comes meanwhile is kept in the history |

Ctrl+N (Run new task) comes with the tray step.

The command palette (Ctrl+K, `src/palette`) is one box that finds a page, a process, a service or an action by a few
letters: a prefix beats a word start, which beats letters inside a word, which beats letters in order with gaps, and a
PID typed in full goes first. Up and Down choose, Enter carries it out, Esc closes it. Tab on a process or a service
lists what can be done with it (show it in its list, End task, End process tree, Location, Efficiency mode, Search
online; Start, Stop, Restart), and each of these is the action the button or the key already has: choosing one selects
that very process in the table (the search cleared, its group opened) and runs the table's own action, so End still
asks first. A process is known by its PID and start time, so a result for one that has ended since finds nothing to
act on, whatever new process got its PID. It searches what is in memory (the commands, the latest snapshot and the
services read last, so the services are there once the Services tab has been opened) and never waits on the system.
`src/registry.rs` is the list of the window's actions that the palette reads and the rail's tooltips take their keys
from; a page added later adds its commands there. It comes in over 160 ms (at once with Animations off). Not built
yet: Settings, Startup, History and the other pages' items, Run new task, Export CSV and the other actions of the later
steps, the shortcut sheet on "?", the first-run tips.

What is kept for the next start is in `%LOCALAPPDATA%\HyperTask\state.json` (next to rustyfiles' settings, as
`hypertask-state.json`, when `RUSTYFILES_CONFIG_DIR` is set): the window's place and size (a place no longer on any
screen is dropped), the page, the rail, the Processes view mode, sort and columns. It is written a moment after a change,
on a thread of its own, and a missing or damaged file means the defaults.

HyperTask can also open from anywhere, even while it is closed. Click **Shortcut key** at the bottom of the rail
and press Ctrl+Alt with a letter, a digit or F1 to F12. HyperTask then puts a `HyperTask.lnk` with those keys in your
Start menu, and Windows starts it (or brings the open window forward) when you press them. Nothing of HyperTask's runs
in the background for it. After an update moves the add-on to a new folder, the next start points the shortcut at the
new copy. **Remove** in the same dialog takes the shortcut out again.

## Languages

The texts are kept in rustyfiles' format, so its translation tools work on them: `t!("key")` in `src/text.rs`, the
English in `src/i18n_en.rs`, every key with its FNV-1a id in `locales/_source.json`, and one `locales/<code>.json`
(`{"<id>": "text"}`) per language. The keys are English for now; Turkish keys and the other languages are the
maintainer's ([gelenmedya/rustyfiles#1156](https://github.com/gelenmedya/rustyfiles/issues/1156)). Russian (`ru-RU.json`), Vietnamese (`vi-VN.json`) and Ukrainian (`uk-UA.json`) are available.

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

[MIT](LICENSE). The built-in interface font Inal Sans is [Cal Sans UI](https://github.com/calcom/sans-ui) by Mark
Davis, renamed and hinted, under the SIL Open Font License 1.1 (`assets/fonts`).
