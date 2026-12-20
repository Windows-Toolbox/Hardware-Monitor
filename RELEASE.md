Unpack the zip anywhere and add the folder in the Windows Toolbox with **Add program…** – or get it there with
one click under **Get programs**.

The `.exe` is not signed (signing costs money). Windows SmartScreen may therefore warn once at the first start of a
downloaded program: *More info → Run anyway*. Updates that the Toolbox downloads are checked against the program's
own signature and do not ask.

After adding it, press **Set up** on its page once: it installs the driver PawnIO, LibreHardwareMonitor and a small
bridge into a folder only admins can write to, and a task in Task Scheduler – Windows asks for admin rights once.
The monitor itself runs without admin rights.

## New in 1.0.3

**After the update, press "Set up" once:** the bridge has the new icon, so Windows sees a new file – the page says
"not set up" until then (admin rights once, as at the first time).

- **An Overview tab** with a tile each for CPU, graphics card, motherboard, memory, drives and the smart plug.
- **Minimum and maximum of every value**, counted since the monitor started – also while the window is closed. A
  "Reset" in each tab; the one in the Overview resets all tabs.
- **The last hour of every value:** a click on a row or a tile shows its curve. Kept only in memory, nothing is
  written to the disk.
- **GPU tab:** why the clock is held back right now, the power against the card's limit, and its PCIe link – with a
  hint when the card runs with fewer lanes than it has or slower than it can under load (Nvidia cards).
- **RAM tab:** the speed the memory runs at against what the modules are made for – does XMP work?
- **Motherboard tab:** +12 V, +5 V, +3.3 V and +3V Standby green within ±5 %, yellow beyond. Boards that
  LibreHardwareMonitor does not convert get +12 V and +5 V from a table in `detail_window.json` (first: MSI MAG
  X570S Tomahawk); other temperatures are called "Temperature #1 …".
- **Sections** in the CPU, GPU, RAM and motherboard tabs (load & clock, temperatures, power, …), some folded.
- **Drives and drive health are one tab**; the whole tab scrolls, "All SMART values" unfolds right into view.
- **Hardware data:** short additions behind the names – video memory, PCIe link, BIOS version and its age (with a
  hint after 12 months), the memory's speed and XMP, SATA/NVMe speed, whether a network adapter is connected – in
  the tab and in "Copy all models". All read without admin rights.
- **A new icon:** a chip with a pulse.
- **Fans:** a fixed value or a changed curve now counts at once (before, the hysteresis could hold the old value).
- **The fans are always handed back and the logs saved**, however a session with the bridge ends; a bridge that
  hangs is ended after 30 s and started again – the taskbar and the fans no longer freeze with it.
- **Settings without the Toolbox:** the settings open in a window of their own when no Toolbox runs.
- **The power logs survive a power cut:** a log is only put in place once it is really on the disk, so there is
  always a complete one. A log that still cannot be read is no longer overwritten – it is put aside as
  `….broken-<time>.json` and `log.txt` says so. One that is only locked for a moment is simply read again.
- **The settings and fan curves are just as safe:** a settings file that is locked or broken at the start is no longer
  overwritten with the defaults.
- **"Test" works while the monitor runs.** Before, it failed and held up the temperatures and the fans for 15 s.
- **A smart plug that does not answer no longer slows down the monitor** – the temperatures and the fans go on.
- **Power tab:** "everything else at the plug" is teal now. Days and hours when the PC was off show the plug's
  standby in light grey, with their own legend entry and hover text.
- **The monitor draws its tray icons itself**, with and without the Toolbox – so they stay where you dragged them
  instead of changing hands whenever the Toolbox starts or quits. Windows lists them as "Hardware Monitor". A click
  on a number opens the detail window; with "Temperatures in the taskbar" off it shows its own symbol. The menu has
  "Set up …" while it is not set up, "Settings", "Start with Windows" and "Check for updates".
- **The order of the two numbers is where you drag them** – the status line follows it. The setting "Icon order"
  is gone. After this update the numbers may stand the other way round once: drag them where you want them.
- The numbers in the taskbar are drawn sharp in the size Windows shows them (Bahnschrift).
- Needs a Toolbox of 2026-12-09 or later; an older one shows the numbers a second time.

## New in 1.0.2

- **Nothing of the power logs is lost any more when Windows shuts down** (or on Quit): the monitor saves them
  before it ends. Before, up to the last 5 minutes were missing.
- **The view "60 minutes" outlasts a restart:** the last hour is saved once a minute; minutes the monitor did not
  run stay empty.

## New in 1.0.1

- **Fans tab:** a switch Graphics card | Motherboard | CPU. Motherboard headers can be given a name (it shows in
  the other tabs too) and be marked as CPU fan; headers that do not turn fold away. "Boost" runs a header at 100 %
  for 5 seconds, so you hear which fan it is. Ctrl / Shift+click selects several fans and sets them together. The
  graphics card shows its fan channels (the driver reports channels, not single fans).
- **Power tab:** stacked bars – CPU + graphics card as their sensors measure them, everything else the smart plug
  measures, the rest of the PC estimated where there is no plug. A new view "60 minutes" (per minute, in W), the
  running period with what is still expected, an average line, kWh or money, a line of the last 2 minutes in
  "Now" and a forecast for the month. On the Toolbox page: the chart as bars or lines.
- **The detail window** has a quieter, more compact look; the bottom line keeps room for two lines.
- **The power logs start anew:** they now keep CPU + GPU per hour; logs of 1.0.0 are discarded at the first start.

Written in Rust, without Python.
