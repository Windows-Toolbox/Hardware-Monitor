# Developing Hardware Monitor

How to build and change the program. How to use it stands in [README.md](README.md), what it does to a PC in
[SECURITY.md](SECURITY.md). It is a kit program of the [Windows Toolbox](https://github.com/Windows-Toolbox/Toolbox): the frame around
its page, the tray icon, saving, updates, "Set up" and the window without a Toolbox come from the shared library described in the
Toolbox's `DESIGN.md`.

## Building

`build.ps1` builds the release and installs it into `dist\` – that folder is the installed program. Requirement: [Rust](https://rustup.rs).
In this order:

1. **The bridge**, compiled with the `csc.exe` that is part of Windows against the LibreHardwareMonitor of `lhm.json` (downloaded once into
   the build folder, checked by its SHA-256). Only when its sources changed: this compiler gives different bytes every time, and
   different bytes mean "Set up" again. What it was built from stands in `LhmBridge.exe.sources` beside it.
2. **The program**, which gets the bridge's SHA-256 in the environment variable `HARDWARE_MONITOR_BRIDGE_SHA256` (`bridge.rs`). The helper
   with admin rights copies only a file with this checksum. A plain `cargo build` or `cargo test` has none: a debug
   build then copies whatever lies there, a release build refuses.
3. Both are searched for the path of the user folder (a warning; with `-ForRelease` an error), then installed.

`release.ps1` publishes a signed release (needs the Toolbox repo next to this one); the version comes from `Cargo.toml`, the text from
`RELEASE.md` and `CHANGELOG.md`.

The shared library (`toolbox-kit`) comes from the Toolbox repo; cargo fetches it. With the Toolbox repo next to
this one and the small `.cargo\config.toml` in the folder above both (Toolbox `DESIGN.md`, section 3), the local
kit is used instead.

## Tests

`cargo test` runs the unit tests, also the bridge's in C#, compiled with the csc.exe of Windows into a temporary folder: its decision
about the heat (`bridge\EmergencyTest.cs`), and the bridge itself with a pretend LibreHardwareMonitor (`bridge\FakeLhm.cs`), whose devices
fail in every way the bridge must stand. That one touches no hardware, needs no admin rights and has names of its own (pipe, FPS
session, the fan chip's mutex), so it runs beside a bridge in use. `cargo test real -- --ignored --nocapture` asks the real bridge and the plug (sets no fan). Set `TOOLBOX_SANDBOX` to a
word of your own when you start the built exe for a try: then it stays apart from an installed one.

## How it fits together

```
 Toolbox ◄─pipe─► HardwareMonitor.exe ◄─pipe─► LhmBridge.exe  (admin, through the task: LibreHardwareMonitor)
                  (the monitor: page,
                   taskbar, fans, power)
                        ▲
                        │ pipe (link.rs)
                        ▼
                  HardwareMonitor.exe --window  (the detail window, a process of its own while it is open)
```

- **The monitor** (`monitor.rs`) runs on the program's worker: it starts the bridge through its task, opens CPU and
  GPU first, the rest in the background. Each round it reads what costs little – CPU, RAM, motherboard, network – and
  the Nvidia card's main values straight from `nvml.dll`; the whole card through LHM every 30 s and the drives every
  minute (measured 2026-12-20: the card costs the bridge ~25 ms, the drives ~16 ms, the rest ~8 ms per round). All of
  it goes into each value's minimum, maximum and last hour (`history.rs`) – in memory only, nothing is written to the
  disk, and gone when the monitor ends. Efficiency mode while
  the detail window is closed and no fan is controlled. It controls the fans, logs the power and reads the smart plug.
- **The detail window** (`window.rs`) says over its pipe what it shows; the monitor then reads that each round and
  sends it. Closing the window gives all its memory back.
- **The bridge** (`bridge\LhmBridge.cs`) is the only part with admin rights. It hands the fans back by itself in every
  case it can (see below). `LhmBridge.exe --hardware-data` (no admin rights) prints the WMI data for the tab
  "Hardware data".
- **Without admin rights, straight from Windows and the driver** (`probe.rs`, `nvml.rs`), a few milliseconds when
  the tab "Hardware data" is read: the PCIe link of the graphics card and the NVMe drives (cfgmgr32, the device's
  `DEVPKEY_PciDevice_*`), the SATA speed (the drive's ATA identify data, `IOCTL_STORAGE_QUERY_PROPERTY`), whether a
  network adapter is connected and how fast (`GetIfTable2`); from the Nvidia driver why the clock is held back,
  the power limit and the card's link (the GPU tab's box, each round while the window is open).
- **Boards LHM does not know**: there +12 V and +5 V come as raw values ("Voltage #5" ≈ 1 V). `"conversions"` in
  `detail_window.json` turns them into "+12V"/"+5V" by board name and factor (first entry: MSI MS-7D54, the X570S
  Tomahawk); the monitor does it right after each reading, so minimum, maximum and history are in volts too.
  +12 V, +5 V, +3.3 V and +3V Standby (3.3 V) get a colour: within ±5 % (ATX) green, up to ±20 % yellow, beyond
  that none (then more likely a wrong conversion than such a voltage).
- **Gear** in the detail window: opens the settings, in the Toolbox or in a window of their own.

## Fans: who hands them back when

The motherboard's fan chip and the graphics card keep the last speed they were told. So whoever sets a fan has to hand it back:

| What happens | Who hands back |
|---|---|
| a fan is set to Auto, its temperature is missing, setting it fails, the program quits or is updated | the monitor (`fans.rs`) |
| the program crashes or is ended by force, or the pipe breaks for another reason | the bridge, when the pipe closes (`Session.Close`), before anything else |
| the program hangs or its curve is far too low, and it gets far too hot | the bridge (`Session.Guard`, `Emergency.cs`) |
| a processor, a graphics card or the motherboard cannot be read (an error, not a missing value) | the bridge, all of them (`Session.Unreadable`); it refuses to set any until it can be read again, and the monitor waits another 30 s (`fans::Blind`). If the group of the processors or of the graphics cards cannot be opened at all, none can be set |
| handing back does not work: another program holds the fan chip's bus, or LHM fails | the bridge tries again with every reading and every 5 s (`Session.Again`) |
| a command hangs in LHM or a driver | the bridge after 15 to 20 s, then it ends itself; the monitor would end it after 30 s |
| the bridge's guard hangs in LHM or a driver | the bridge, at the next command that has waited 15 s for it |
| the bridge crashes (an exception nobody caught) | the bridge, in its last moment (`UnhandledException`) |
| the user signs out | the monitor; the bridge asks Windows to be ended after it |
| "Set up" or "Uninstall" while a fan is controlled | the monitor ends its session first |
| the bridge is ended by force | nobody. The fans keep their speed until Windows restarts: a new bridge finds the board's fan chip in manual mode and takes that for the state to go back to |

**Far too hot** is 100 °C at the processor or 95 °C at the graphics card's core in three readings in a row, one every 5 s. The
limits lie well above the monitor's own rule (100 % from the red limits on, by default 90 and 83 °C): 100 °C is where many Intel
processors slow themselves down (one with too little cooling can stay there under full load; then the board has the fans until it has
cooled down), graphics cards hold themselves at 83 to 90 °C. The hot spot is not used; on a healthy card it can be 100 °C. A processor with a lower limit of its own (many Ryzens: 90 or
95 °C) never gets there – it slows itself down, as without this program.

Then every fan goes back, and `set_fan` is answered with an error that begins with `too hot: ` until both have been cool (80 and
75 °C) for a minute, or until there is a new connection, which is a new bridge. The controller in `fans.rs` does not fight it: it shows
"far too hot – handed back", leaves all fans alone and asks again every 30 s.

The bridge reads the temperatures for this only while fans are controlled (or until it has cooled down), and takes the processor's
from the monitor's own reading if that is younger than 3 s. The graphics card costs it about 25 ms every 5 s. The commands and
this guard use LHM one after the other (the lock `lhm`); only a hand-back does not wait for a command that hangs. LHM itself gives up
after 10 ms if another program (HWiNFO …) uses the bus of the fan chip, and says nothing; so the bridge takes the mutex of that bus
before it hands back.

## The data

`dist\data\` holds `settings.json` (settings, fan curves, the window's place), `hardware_monitor_energy.json` and
`hardware_monitor_plug.json` (the power logs), `hardware_monitor_minutes.json` (the last hour per minute),
`hardware_monitor_drives.json` (the drives' wear) and `log.txt`. The Toolbox's *Export…* takes all of it along except the log.
The power logs are of version 2 since 2026-11-24 (per hour also
CPU + GPU); a log of version 1 is discarded at the next start. The logs are saved every 5 minutes, the last hour
once a minute, and all three when the monitor ends – also when Windows shuts down; only a crash or a power cut
loses the time since (the plug's counter brings back its energy). A file is put in place only once it is on the
disk; one that cannot be read anyway is put aside as `<name>.broken-<time>.json`, never overwritten. One that
another program has locked (a virus scanner, a backup) is tried again for 2 s first.

Which values the detail window shows is set in `detail_window.json` – its `help` at the top explains the format. The zip holds a copy
beside the exe; the program in this repo's `dist\` reads the one of the repo.

## The files

| Path | What |
|---|---|
| `src/main.rs` | the page, Start/Stop, the status, "Set up", the detail window's pipe |
| `src/monitor.rs` | the monitor's loop: reading, taskbar, power, plug, fans, what the window wants |
| `src/bridge.rs`, `bridge/LhmBridge.cs`, `lhm.json` | the bridge to LibreHardwareMonitor, its setup steps, the pinned versions of LHM and PawnIO |
| `bridge/FakeLhm.cs` | the pretend LibreHardwareMonitor for the bridge's tests in `src/bridge.rs` |
| `bridge/Emergency.cs`, `bridge/EmergencyTest.cs` | when the bridge takes the fans away from the program (the decision alone), and its test |
| `src/sensors.rs`, `src/nvml.rs` | what the bridge reads and what is chosen from it; the Nvidia values straight from the driver |
| `src/probe.rs` | PCIe link, SATA speed, network connection – from Windows, without admin rights |
| `src/panels.rs` | the boxes above the tabs GPU (clock limit, power limit, PCIe), RAM (speed, XMP) and Motherboard (the voltages' colours) |
| `src/fans.rs`, `src/energy.rs`, `src/plug.rs` | fan curves, "Check", pumps, the power estimate and logs, the smart plug (Modbus TCP, mDNS) |
| `src/drive_log.rs` | the drives' wear, one entry a day (`data\hardware_monitor_drives.json`), and the forecast of their life from it |
| `src/window.rs`, `src/link.rs` | the detail window and what goes between it and the monitor |
| `src/history.rs`, `src/chart.rs` | each value's minimum, maximum and last hour (in the monitor's memory), and its chart in the window |
| `src/content.rs`, `detail_window.json` | which tab shows which values |
| `src/overview_view.rs`, `src/power_view.rs`, `src/fan_view.rs`, `src/drive_view.rs`, `src/hardware_data.rs` | the tabs Overview, Power, Fans, Drives, Hardware data |
| `.cargo/config.toml` | links the Visual C++ runtime into the exe – a fresh Windows may not have it |
| `assets/`, `tools/make_icon.py` | `i18n.json` (all texts), `icon.ico` – drawn by `make_icon.py` (Pillow) |

## Rules for changes

- Everything is Rust, except the bridge `bridge\LhmBridge.cs` (C#, because LibreHardwareMonitor is a .NET library).
  Keep the bridge small: it only hands over raw values – what they mean is worked out in Rust. The one thing it decides itself is
  when the fans go back.
- A change to `LhmBridge.cs` or `Emergency.cs` makes "Set up" necessary again (the installed copy differs) – until then the monitor
  reads nothing. Say so before installing such a build.
- What goes over the bridge's pipe is only added to, never changed.
- The fan curve editor controls the real fans – never switch a fan to Curve or Fixed on somebody's PC without
  asking.
- Names of settings, of actions and of the files in `data\` stay: the user's data lives on.
- Everything optional is off by default.
- New texts: `assets\i18n.json`, German and English, in plain words. No words of place ("above", "below") for things on the page: name
  the button or the section.
- Keep the checklist up to date, and `CHANGELOG.md` if users notice the change.

## Checklist

✓ checked, ◐ built, not checked by hand yet. (The dates before 2026-12-23 are from the time before the first public version.)

- ✓ Tests: page keys, texts, settings of the Python version's time, the bars of the power chart, fan curves, the plug's log, drive
  health rules, hardware data from the bridge's rows (and the overview's copy with its additions), the window's content
  file, the board's tabs, the conversions and the voltages' colours, the memory's rating by part number
- ✓ Set up / Test / Uninstall (2026-11-24): one admin prompt, the bridge reads with admin rights, Clean up leaves it
  alone, Uninstall removes task and folder
- ✓ The monitor (2026-11-24): status line, numbers in the taskbar with a stripe, privacy mode in the tray menu,
  efficiency mode, the smart plug
- ✓ The detail window (2026-11-24): list tabs (select, copy, fold), privacy mode, size and place kept; Power (views,
  tiles, hover, Copy table), Fans (curve editor on real fans), Drive health, Hardware data (Overview / Details, Copy)
- ✓ Fan curves and the window's place taken over from the Python version's `hardware_monitor.json` (2026-11-24,
  on the developer PC; the old file went at the next start)
- ✓ Fans tab with groups (2026-11-24, tried by hand 2026-12-21): the switch
  Graphics card | Motherboard | CPU, fan channels with their hover text, headers that do not turn folded away, names
  and "CPU fan" for headers (`fan_names`, `cpu_fans` in `settings.json`; the names also stand in the tab "All"; until 2026-12-20 the fans were in the list tabs too),
  several fans edited together (Ctrl / Shift+click, "select all"), "Boost" (5 s at 100 %, the monitor ends it)
- ✓ The detail window in the compact look of the kit (2026-11-24, tried by hand 2026-12-21): smaller text, tabs as text
  with an underline, the fan groups as one switch, column headings in small capitals
- ✓ Power tab, new (2026-11-24, tried by hand 2026-12-21): stacked bars
  (CPU + GPU measured, everything else at the plug, the rest of the PC estimated where the plug did not measure),
  the running bar with "expected" dashed, the average line, kWh | money, the line of the last 2 minutes, the month's
  forecast; the setting "Chart" bars | lines on the page; logs of version 2 (old ones discarded); the view
  "60 minutes" per minute in W (the last hour is saved once a minute and outlasts a restart); with lines, the running period's
  point stands where it is expected to end (dashed) – too early in it, it is left out, so a new hour does not pull
  the lines down
- ✓ 2026-12-12, tried by hand 2026-12-21: **Test** while the monitor runs goes over its
  connection (before, it always failed and held up the taskbar and the fans for 15 s); the smart plug is read on a
  thread of its own, so one that does not answer holds up nothing (to try: pull it or its Wi-Fi for a minute)
- ✓ Overview, minimum / maximum and history (2026-12-20, tried by hand 2026-12-21): the tab "Temperatures" became "Overview" (a tile
  per device, a click shows its last hour); every list tab has the columns now / Min / Max since the monitor started,
  "Reset" per tab (in the overview: all tabs) and a click on a row shows its last hour below it; the fans stand only
  in the tab "Fans"; "Drives" and "Drive health" are one tab (the values of right now, the SMART table folded away);
  in the background the monitor reads the cheap values each round, the card's main values through NVML, the whole
  card every 30 s and the drives every minute
- ✓ Tabs as in the board, part 2 (2026-12-20, tried by hand 2026-12-21): CPU, GPU, RAM and Motherboard in sections with their own names (some folded at the
  start, the number of values beside each heading); the GPU tab's box (clock limited by …, power limit, PCIe link),
  the RAM tab's box (speed now against the modules' rating – XMP works or not; the rating from the part number of
  G.Skill, Corsair, Kingston, Crucial Ballistix, TeamGroup, ADATA), the voltages' colours and the conversion of
  +12 V/+5 V on the MS-7D54; in "Hardware data" the additions in the overview and its copy (video memory and PCIe
  link, BIOS version and date, the memory in total and its speed, the drives' link, the network's connection) and
  as fields of their own (BIOS age with a hint from 12 months, the drives' health from the monitor)
- ◐ Tabs as in the board, part 3 (2026-12-20, tried by hand on the real fans 2026-12-21; open: two headers do not
  take their settings yet – probably because of the pump, left for later): in the tab "Fans" a
  header can be marked as **Pump** (`pumps` in `settings.json`): controlled it never runs below 60 %, "Check" leaves
  it out, and when a pump that turned reads 0 rpm three times in a row the page says so in red, the tab shows it red
  and, with the switch “Show a window when a pump stops”, a message comes once. **Check** (one header) and **Check all** run headers 5 s at 100 % and 5 s at 40 %,
  measure the speed in both and say "follows the control", "does not follow" (a 3-pin fan on PWM – DC in the BIOS)
  or "does not turn"; then the header is as set again. In the tab "Drives" a **forecast** of an SSD's life: the
  monitor notes once a day per drive what was written and the life left; from 3 days on it says "about 5 years at
  20 GB a day" (wear per GB written so far × GB a day lately)
- ◐ Too hot is said (2026-12-24, tests only, not yet by hand): from the red limit of CPU or GPU on the status is red and says
  "CPU 97 °C (too hot)", with or without the numbers in the taskbar. The Toolbox makes an alarm of it when it lasts 5 s
- ✓ Tabs as in the board, part 4 (2026-12-21, tried by hand: the box on a 5800X3D, FPS of a game in a window
  beside the detail window; needs "Set up" once – the bridge is new): above
  the CPU tab a box with a Ryzen's **PPT, TDC and EDC** against their limits and the one closest to its limit, from
  the SMU's PM table through the PawnIO module LHM brings along (no driver of our own). Only while the CPU tab is
  shown and at most every 2 s, since each reading asks the SMU to copy its table (message 0x05, which changes no
  setting); the first copy after a start is often refused, so the bridge asks once more. Layouts of Ryzen 3000 and
  5000 (checked on a 5800X3D, table 0x380905); EDC is worked out like ryzen_monitor does. **FPS** of the game as a
  tile in the overview (switch on the page, off by default): an ETW session in the bridge on the frames programs
  present (DXGI, D3D9, the graphics kernel – like PresentMon, nothing goes into the game), only while the overview
  is shown; the game is the program that presents and keeps the card's 3D engine busy (≥ 10 %, Windows' "GPU
  Engine" counters), the one in front first
- ◐ The bridge hands the fans back by itself (2026-12-23): too hot, a command that hangs, a crash of the bridge. Tried with a pretend
  LibreHardwareMonitor, never on real hardware; the decision has its own test
- ◐ What cannot be read costs only itself (2026-12-24, tests with the pretend LibreHardwareMonitor only): a device or a group that fails is
  named in the log once and the rest is shown; if the fans depend on it, they go back
- ◐ "Set up" through `setup::plan` with the checksum of the bridge and PawnIO in a fixed version (2026-12-23)
- ◐ A fresh PC from the release zip alone

## Later

- **A better "expected" for the day and the month** (idea of 2026-11-24): today the running day is
  expected to reach the average of the finished days, the month its pace so far. Better: a small method that looks
  at how the days went before – weekdays against weekends, what a morning or an evening usually uses – and expects
  the rest of the day or the month's remaining days from that.
