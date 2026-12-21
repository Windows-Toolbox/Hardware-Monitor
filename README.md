# Hardware Monitor

CPU and GPU temperature as numbers in the taskbar; a click on one opens a window with almost all hardware values
in tabs – plus power consumption with costs (estimated, or measured by a smart plug), fan curves, drive health (like
CrystalDiskInfo), the fixed hardware data and a privacy mode. A program of the
[Windows Toolbox](https://github.com/Windows-Toolbox/Toolbox).

> **Downloaded from the releases?** The `.exe` is not signed (signing costs money). Windows SmartScreen may warn
> once at the first start: *More info → Run anyway*.

## Rules for Claude (read first)

These rules hold on every PC and in every session; they are here because `CLAUDE.md` and Claude's memory stay local.

- Everything is Rust, except the bridge `bridge\LhmBridge.cs` (C#, because LibreHardwareMonitor is a .NET library).
  Keep the bridge small: it only hands over raw values – what they mean is worked out in Rust.
- A change to `LhmBridge.cs` makes "Set up" necessary again (the installed copy differs) – until then the monitor
  reads nothing. Say so before installing such a build.
- New texts: `assets\i18n.json`, German and English.
- The fan curve editor controls the real fans – never switch a fan to Curve or Fixed on the developer's PC without
  asking.
- Keep the checklist below up to date.

## Using it

1. Add the folder in the Toolbox (**Add program…**), or get it under **Get programs**.
2. Press **Set up** on its page. It installs the driver PawnIO (winget), downloads LibreHardwareMonitor (checked by
   its SHA-256), puts it and the bridge into `C:\Program Files\WindowsToolbox\hardware_monitor\` and registers the
   task `\WindowsToolbox\hardware_monitor`. Windows asks for admin rights once.
3. **Start**. **Start with Windows** in the Toolbox starts it at sign-in.

A click on a temperature in the taskbar (or "Open" in the Toolbox) opens the detail window. The settings are on the
page; the privacy mode can also be switched in the tray menu and in the window. Which values the detail window
shows is set in `detail_window.json` – its `help` at the top explains the format.

What is yours lies in `dist\data\`: `settings.json` (settings, fan curves, the window's place),
`hardware_monitor_energy.json` and `hardware_monitor_plug.json` (the power logs), `hardware_monitor_minutes.json`
(the last hour per minute) and `log.txt`. The Toolbox's
*Export…* takes all of it along except the log. The power logs are of version 2 since 2026-11-24 (per hour also
CPU + GPU); a log of version 1 is discarded at the next start. The logs are saved every 5 minutes, the last hour
once a minute, and all three when the monitor ends – also when Windows shuts down; only a crash or a power cut
loses the time since (the plug's counter brings back its energy). A file is put in place only once it is on the
disk; one that cannot be read anyway is put aside as `<name>.broken-<time>.json`, never overwritten. One that
another program has locked (a virus scanner, a backup) is tried again for 2 s first.

## Removing it

Press **Uninstall** in the section "Setup" before you delete the folder: it removes the task and the protected
folder (Windows asks for admin rights once). The driver PawnIO stays – other programs (FanControl,
LibreHardwareMonitor) may use it; it can be removed in Windows Settings under Apps. The Toolbox's *Uninstall all*
removes the task and the folder too.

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
  idle. It controls the fans, logs the power and reads the smart plug.
- **The detail window** (`window.rs`) says over its pipe what it shows; the monitor then reads that each round and
  sends it. Closing the window gives all its memory back.
- **The bridge** (`bridge\LhmBridge.cs`) is the only part with admin rights. When its connection ends, every fan it
  set goes back to Auto. `LhmBridge.exe --hardware-data` (no admin rights) prints the WMI data for the tab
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
- **Gear** in the detail window: opens the page in the Toolbox.

## Building

`build.ps1` builds the release, compiles the bridge with the `csc.exe` that is part of Windows (only when its source
changed) and installs both into `dist\`. `release.ps1` puts exe, bridge, manifest, README and `detail_window.json`
into a signed zip and publishes it as a GitHub release (the version from `Cargo.toml`).

`cargo test` runs the unit tests; `cargo test real -- --ignored --nocapture` asks the real bridge and the plug
(sets no fan).

## The files

| Path | What |
|---|---|
| `src/main.rs` | the page, Start/Stop, the status, "Set up", the detail window's pipe |
| `src/monitor.rs` | the monitor's loop: reading, taskbar, power, plug, fans, what the window wants |
| `src/bridge.rs`, `bridge/LhmBridge.cs`, `lhm.json` | the bridge to LibreHardwareMonitor, its setup steps, the pinned LHM version |
| `src/sensors.rs`, `src/nvml.rs` | what the bridge reads and what is chosen from it; the Nvidia values straight from the driver |
| `src/probe.rs` | PCIe link, SATA speed, network connection – from Windows, without admin rights |
| `src/panels.rs` | the boxes above the tabs GPU (clock limit, power limit, PCIe), RAM (speed, XMP) and Motherboard (the voltages' colours) |
| `src/fans.rs`, `src/energy.rs`, `src/plug.rs` | fan curves, "Check", pumps, the power estimate and logs, the smart plug (Modbus TCP, mDNS) |
| `src/drive_log.rs` | the drives' wear, one entry a day (`data\hardware_monitor_drives.json`), and the forecast of their life from it |
| `src/window.rs`, `src/link.rs` | the detail window and what goes between it and the monitor |
| `src/history.rs`, `src/chart.rs` | each value's minimum, maximum and last hour (in the monitor's memory), and its chart in the window |
| `src/content.rs`, `detail_window.json` | which tab shows which values |
| `src/overview_view.rs`, `src/power_view.rs`, `src/fan_view.rs`, `src/drive_view.rs`, `src/hardware_data.rs` | the tabs Overview, Power, Fans, Drives, Hardware data |
| `assets/`, `tools/make_icon.py` | `i18n.json` (all texts), `icon.ico` – drawn by `make_icon.py` (Pillow) |

## Checklist

✓ checked, ◐ built, not checked by hand yet.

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
- ◐ Fans tab with groups (2026-11-24, seen in screenshots with the real fans, not clicked by hand): the switch
  Graphics card | Motherboard | CPU, fan channels with their hover text, headers that do not turn folded away, names
  and "CPU fan" for headers (`fan_names`, `cpu_fans` in `settings.json`; the names also stand in the tab "All"; until 2026-12-20 the fans were in the list tabs too),
  several fans edited together (Ctrl / Shift+click, "select all"), "Boost" (5 s at 100 %, the monitor ends it)
- ◐ The detail window in the compact look of the kit (2026-11-24, seen in screenshots): smaller text, tabs as text
  with an underline, the fan groups as one switch, column headings in small capitals
- ◐ Power tab, new (2026-11-24, seen in screenshots against a stand-in monitor with the old logs): stacked bars
  (CPU + GPU measured, everything else at the plug, the rest of the PC estimated where the plug did not measure),
  the running bar with "expected" dashed, the average line, kWh | money, the line of the last 2 minutes, the month's
  forecast; the setting "Chart" bars | lines on the page; logs of version 2 (old ones discarded); the view
  "60 minutes" per minute in W (the last hour is saved once a minute and outlasts a restart); with lines, the running period's
  point stands where it is expected to end (dashed) – too early in it, it is left out, so a new hour does not pull
  the lines down
- ◐ 2026-12-12, covered by tests, not tried in the running program yet: **Test** while the monitor runs goes over its
  connection (before, it always failed and held up the taskbar and the fans for 15 s); the smart plug is read on a
  thread of its own, so one that does not answer holds up nothing (to try: pull it or its Wi-Fi for a minute)
- ◐ Overview, minimum / maximum and history (2026-12-20, seen in screenshots against a stand-in monitor with the
  developer PC's values; the monitor's side only by unit tests): the tab "Temperatures" became "Overview" (a tile
  per device, a click shows its last hour); every list tab has the columns now / Min / Max since the monitor started,
  "Reset" per tab (in the overview: all tabs) and a click on a row shows its last hour below it; the fans stand only
  in the tab "Fans"; "Drives" and "Drive health" are one tab (the values of right now, the SMART table folded away);
  in the background the monitor reads the cheap values each round, the card's main values through NVML, the whole
  card every 30 s and the drives every minute
- ◐ Tabs as in the board, part 2 (2026-12-20, covered by tests, tried on the developer PC only through tests and
  the running program's start): CPU, GPU, RAM and Motherboard in sections with their own names (some folded at the
  start, the number of values beside each heading); the GPU tab's box (clock limited by …, power limit, PCIe link),
  the RAM tab's box (speed now against the modules' rating – XMP works or not; the rating from the part number of
  G.Skill, Corsair, Kingston, Crucial Ballistix, TeamGroup, ADATA), the voltages' colours and the conversion of
  +12 V/+5 V on the MS-7D54; in "Hardware data" the additions in the overview and its copy (video memory and PCIe
  link, BIOS version and date, the memory in total and its speed, the drives' link, the network's connection) and
  as fields of their own (BIOS age with a hint from 12 months, the drives' health from the monitor)
- ◐ Tabs as in the board, part 3 (2026-12-20, covered by tests, not tried on real fans yet): in the tab "Fans" a
  header can be marked as **Pump** (`pumps` in `settings.json`): controlled it never runs below 60 %, "Check" leaves
  it out, and when a pump that turned reads 0 rpm three times in a row the page says so in red, the tab shows it red
  and a message comes once. **Check** (one header) and **Check all** run headers 5 s at 100 % and 5 s at 40 %,
  measure the speed in both and say "follows the control", "does not follow" (a 3-pin fan on PWM – DC in the BIOS)
  or "does not turn"; then the header is as set again. In the tab "Drives" a **forecast** of an SSD's life: the
  monitor notes once a day per drive what was written and the life left; from 3 days on it says "about 5 years at
  20 GB a day" (wear per GB written so far × GB a day lately)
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
- ◐ A fresh PC from the release zip alone

## Later

- **A better "expected" for the day and the month** (idea of the user, 2026-11-24): today the running day is
  expected to reach the average of the finished days, the month its pace so far. Better: a small method that looks
  at how the days went before – weekdays against weekends, what a morning or an evening usually uses – and expects
  the rest of the day or the month's remaining days from that.
