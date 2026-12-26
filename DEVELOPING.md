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
session, the fan chip's mutex), so it runs beside a bridge in use. `cargo test real -- --ignored --nocapture` asks the real bridge and the plug (sets no fan). `cargo test how_far_off
-- --ignored --nocapture` measures what the Power tab expects against copies of real power logs (`HM_LOGS` = their folder; it prints only
average errors). Set `TOOLBOX_SANDBOX` to a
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
- **When the Nvidia driver does not answer** (`nvml::Link`; an update of the driver breaks the connection for good): the
  GPU has no temperature ("--") and fans that follow it go back to automatic. LHM is no way round it: it keeps its last value without an
  error (tried 2026-12-26 with 0.9.6). After three failures in a row the connection is dropped and opened again every 30 s; the log
  says once that it is lost and once that it is back. `nvmlInit` pins `nvml.dll` in the process, so freeing it does not bring the new
  one: from the second time on it is loaded by its path in the driver store, which is another one for each version of the driver.
  A PC without such a card is asked once per connection to the bridge.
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
- **The displays** (`displays.rs`), also without admin rights and only read: what a display says about itself from its EDID, which Windows
  keeps in the registry; how it runs from the display configuration (`QueryDisplayConfig`). The detail window reads them itself, on a
  thread of its own: while the tab "Displays" is shown every 5 s (about 10 ms on the developer PC), and once for "Hardware data".
  Nothing is sent to a display (no DDC/CI).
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

**The slowest speed** is 30 % for everything that is not on a graphics card – the board's headers, coolers and controllers on USB. The
bridge keeps to it (`Least` in `LhmBridge.cs`), whoever asks, so no program can switch a fan off through it, and says it as `min` of the control;
the controller and the curve editor take it from there. Never above what a control can do: one with a maximum of 25 % runs at 25 %. A
graphics card keeps its driver's minimum. A pump's 60 % are a rule of `fans.rs` alone. A fan stands still only after it was handed back
(Auto). Curves and fixed speeds saved below the limit are not changed, only raised when they are applied and drawn.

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

`dist\data\` holds `settings.json` (settings, fan curves, names of fans and devices, the window's place),
`power_per_hour_estimated.json` and `power_per_hour_smart_plug.json` (the power logs), `power_last_60_minutes.json` (the last hour per
minute), `drive_wear_per_day.json` (the drives' wear) and `log.txt`. The Toolbox's *Export…* takes all of it along except the log.

Until 2.0.0 the logs were called `hardware_monitor_energy`, `_plug`, `_minutes` and `_drives.json`. Every start gives old ones the new
names (`data_files.rs`), because they can come back: an import of an export made by 2.0.0 (the Toolbox ends the program, writes the files
and starts it again), or 2.0.0 run once more. If both are there, the old name wins – an import is meant to replace what is here –, and the
other one is put aside as `<name>.replaced-<time>.json`. One that stays locked is used under its old name until the next start.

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
| `src/displays.rs` | the connected displays: EDID, resolution, refresh rate, HDR – from Windows, without admin rights |
| `src/panels.rs` | the boxes above the tabs GPU (clock limit, power limit, PCIe), RAM (speed, XMP) and Motherboard (the voltages' colours) |
| `src/fans.rs`, `src/energy.rs`, `src/plug.rs` | fan curves, "Check", pumps, the power estimate and logs, the smart plug (Modbus TCP, mDNS) |
| `src/drive_log.rs` | the drives' wear, one entry a day (`data\drive_wear_per_day.json`), and the forecast of their life from it |
| `src/data_files.rs` | the logs' names in `data\`, taking over the ones of 2.0.0, deleting them |
| `src/device_names.rs` | the names the user gives to devices, and where the other tabs may show them |
| `src/forecast.rs` | what today and this month are expected to use, from what days like them usually used |
| `src/window.rs`, `src/link.rs` | the detail window and what goes between it and the monitor |
| `src/history.rs`, `src/chart.rs` | each value's minimum, maximum and last hour (in the monitor's memory), and its chart in the window: small under a row or tile, large with zoom after a click into it |
| `src/content.rs`, `detail_window.json` | which tab shows which values |
| `src/overview_view.rs`, `src/power_view.rs`, `src/fan_view.rs`, `src/drive_view.rs`, `src/display_view.rs`, `src/hardware_data.rs` | the tabs Overview, Power, Fans, Drives, Displays, Hardware data |
| `.cargo/config.toml` | links the Visual C++ runtime into the exe – a fresh Windows may not have it |
| `assets/`, `tools/make_icon.py` | `i18n.json` (all texts), `icon.ico` – drawn by `make_icon.py` (Pillow) |

## How some values are made

- **Ryzen's PPT, TDC and EDC** (the box above the CPU tab, `ryzen.rs`): from the SMU's PM table, through the PawnIO module LHM brings
  along (no driver of our own). Only while the CPU tab is shown and at most every 2 s, since each reading asks the SMU to copy its table
  (message 0x05, which changes no setting). The first copy after a start is often refused, so the bridge asks once more. Layouts of
  Ryzen 3000 and 5000 (checked on a 5800X3D, table 0x380905); EDC is worked out like ryzen_monitor does.
- **FPS** (`fps.rs`): an ETW session in the bridge on the frames programs present (DXGI, D3D9, the graphics kernel – like PresentMon,
  nothing goes into the game), only while the overview is shown. The game is the program that presents and keeps the card's 3D engine
  busy (≥ 10 %, Windows' "GPU Engine" counters), the one in front first.
- **"Check" and "Check all"** (`fans.rs`): 5 s at 100 % and 5 s at 40 %, the speed measured in both: "follows the control", "does not
  follow" (a 3-pin fan on PWM – DC in the BIOS) or "does not turn". Then the header is as set again.
- **A pump** (`pumps` in `settings.json`): controlled it never runs below 60 %, "Check" leaves it out, and 0 rpm three times in a row
  after it turned is said in red (a message only with “Show a window when a pump stops”).
- **"Expected" for the day and the month** (`forecast.rs`): what is used so far + what days of this kind (weekday or weekend) usually used in
  the hours still to come + for the month a usual day of its kind for each day left. "Usual": the last 8 weeks, averaged without the highest
  and the lowest tenth. From 3 finished days of a kind on; until then the average of the finished days and the month at the same pace. With a
  smart plug only days it measured completely. The texts in the tab say which of the two ways it is.
- **The forecast of an SSD's life** (`drive_log.rs`): wear per GB written so far × GB a day lately, from 3 days on.
- **The memory's rated speed** (`panels.rs`): from the part number of G.Skill, Corsair, Kingston, Crucial Ballistix, TeamGroup and ADATA.
- **Too hot**: from the red limit of CPU or GPU on the status is red and says so, with or without the numbers in the taskbar. The Toolbox
  makes an alarm of it when it lasts 5 s.
- **A device's own name** (tab "Hardware data", `device_names` in `settings.json`): belongs to the device's `key` in `hardware_data.rs` – vendor and
  product ID for USB, `PNPDeviceID` for cards, network and sound, model and serial number for drives, slot, part and serial number for
  memory, else the name. A new kind of device only has to fill in `key` (`Device::with_key`, beginning with its category); without one, or
  if two devices share it, it cannot be renamed. The key may hold a serial number: never show, copy or log it. The other tabs know only
  the names of LHM and show the given one only if it is certain which device it is (`Headings`); `detail_window.json` goes on
  matching the original names.
- **The smart plug** is read on a thread of its own, so one that does not answer holds up nothing.

## Rules for changes

- Everything is Rust, except the bridge `bridge\LhmBridge.cs` (C#, because LibreHardwareMonitor is a .NET library).
  Keep the bridge small: it only hands over raw values – what they mean is worked out in Rust. The two things it decides itself are
  when the fans go back and how slow they may run.
- A change to `LhmBridge.cs` or `Emergency.cs` makes "Set up" necessary again (the installed copy differs) – until then the monitor
  reads nothing. Say so before installing such a build.
- What goes over the bridge's pipe is only added to, never changed.
- The fan curve editor controls the real fans – never switch a fan to Curve or Fixed on somebody's PC without
  asking.
- Names of settings, of actions and of the files in `data\` stay: the user's data lives on. (The logs were renamed once, in 2.1.0, as their
  names did not say what is in them. That took `data_files.rs`, which has to stay: exports of 2.0.0 bring the old names back.)
- Everything optional is off by default.
- New texts: `assets\i18n.json`, German and English, in plain words. No words of place ("above", "below") for things on the page: name
  the button or the section.
- Keep the checklist up to date, and `CHANGELOG.md` if users notice the change.

## Checklist

What to try by hand after a change to it. ✓ tried by hand, ◐ so far only by the tests.

- ✓ Set up / Test / Uninstall: one admin prompt each, Uninstall removes task and folder
- ✓ Taskbar numbers, status line, privacy mode in the tray menu, efficiency mode
- ✓ The detail window: lists (select, copy, fold), minimum / maximum / last hour, Reset, size and place kept
- ✓ Overview, CPU with the Ryzen box, GPU, RAM, Motherboard, Drives with the SMART table, Hardware data and its copy
- ◐ Displays: a click on a value copies it, a second display plugged in or switched off, the hint about the refresh rate
- ✓ Power: views, tiles, bars and lines, "expected", Copy table
- ✓ FPS of a game in a window beside the detail window
- ✓ Fans on the real hardware: curve, fixed, several together, names, Boost, Pump, Check. **Open:** two headers on the developer PC do
  not take their settings, probably because of the pump
- ◐ The large chart: wheel, touchpad pinch, dragging, keys, a narrow window, drives' values
- ◐ The least speed of 30 %: the editor's grey area, a header set to 30 % on the real hardware
- ◐ "Expected" for the day and the month from days like them, and the old way with too few days
- ◐ The smart plug or its Wi-Fi off for a minute: taskbar and fans go on
- ◐ Too hot: the status turns red, the Toolbox gives an alarm
- ◐ The bridge hands the fans back by itself: too hot, a command that hangs, a crash of the bridge, a device that cannot be read (only
  with the pretend LibreHardwareMonitor)
- ◐ "Set up" of 2.0.0 (checksum of the bridge, PawnIO in a fixed version)
- ◐ A fresh PC from the release zip alone
- ◐ The logs of 2.0.0 are there after the update; an import of an export made by 2.0.0
- ◐ A name for a device: pencil, F2, right click; after a restart; in the other tabs
- **Open:** an update of the Nvidia driver while the monitor runs: "--" for up to half a minute, then the temperature is back and the log says "answers again" (tried only with a
  pretend card and by loading a second `nvml.dll` beside the first)

## Later

- **Setting a display** (brightness, contrast, volume, input, through DDC/CI): the developer's display answers no such query, so it could not
  be tried. If it comes: only behind a switch that is off by default, only what the display reports, and a question before changing the input.
