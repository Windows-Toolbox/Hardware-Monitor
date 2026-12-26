# Security

## What this program does to your PC

**Admin rights.** The program itself (`HardwareMonitor.exe`) runs without them. One small part has them: the bridge `LhmBridge.exe`, which
reads the sensors through LibreHardwareMonitor and sets the fans. **Set up** and **Uninstall** ask Windows for admin rights, each once.

**What “Set up” puts into Windows:**

| What | Where | Goes with |
|---|---|---|
| the driver [PawnIO](https://pawnio.eu), version 2.2.0, through winget | Windows' drivers and services | Windows' *Settings → Apps* (other programs may use it, so “Uninstall” leaves it) |
| [LibreHardwareMonitor](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor) 0.9.6, unchanged, and the bridge | `C:\Program Files\WindowsToolbox\hardware_monitor\` | **Uninstall** |
| a task without a trigger; only the program starts it | Task Scheduler, `\WindowsToolbox\hardware_monitor` | **Uninstall** |

If a PawnIO is there already, it stays as it is, whatever its version.

**What it changes in the hardware.** The speed of fans that you set, boost or check – nothing else. To read some values it asks the hardware
for them: the SMART data of the drives, and on a Ryzen, only while the CPU tab is shown, the processor's table of its power limits.
The FPS tile (off by default) uses Windows' own event tracing while the overview is shown; nothing goes into a game.

**Network.**

- **Set up** downloads LibreHardwareMonitor from GitHub (`github.com` and its download servers), and winget downloads PawnIO, also from GitHub,
  after it has asked its own package source at Microsoft.
- `api.github.com` and GitHub's download servers, when you look for an update or install one.
- Only if **Read the plug** is on: it looks for a smart plug on the home network (mDNS, UDP port 5353) and reads it (Modbus TCP, port 502). It
  never switches the plug.

There is no telemetry, no account and no server of ours. Your values stay on the PC.

**What is stored, and where.** Everything lies in `data\` in the program's folder, readable for every program you run:

| File | Content |
|---|---|
| `settings.json` | your settings, fan curves, names of fans, the place of the detail window; for each device you gave a name: that name, its original one and an ID of the device, which can hold its **serial number** (drives, memory, some USB adapters) |
| `power_per_hour_estimated.json`, `power_per_hour_smart_plug.json`, `power_last_60_minutes.json` | the power consumption per hour and the last hour per minute, only if you log it |
| `drive_wear_per_day.json` | per drive (model and **serial number**) and day: what was written, and the life left |
| the same names with `.replaced-` and a time | such a log that an import (or an older version) replaced |
| `log.txt`, `log.old.txt` | starts, errors (also which device or drive could not be read), names of fans, the plug's address on the home network; with the FPS tile the name of the game |
| `window.json` | where the settings window was |
| `installed.json` | the names of the program's own files, after an update |

Minimum, maximum and the last hour of each value are kept in memory only.

**Outside its folder** it writes, besides what “Set up” does, one thing, and only if you switch on **Start with Windows**: the entry
`WindowsToolbox.hardware_monitor` in the startup programs of your Windows account. The same switch removes it.

## How it is protected

- The bridge lies in a folder only admins can write to, so no other program can swap what the task starts.
- The program carries the SHA-256 checksum of the bridge and of LibreHardwareMonitor. “Set up” checks exactly the bytes it installs and refuses
  others.
- The bridge has no settings and reads no files that say what to do. It listens on a named pipe that only your own Windows account can
  open, takes one connection and knows a handful of commands: read values, set a fan, hand it back.
- The bridge sets no fan slower than 30 %, whatever program asks for it; one that can do no more than that runs at its maximum. Only a
  graphics card's fans are left to the minimum of its driver.
- **Fans go back to the automatic control** of the board or the card when the program ends, crashes or closes the connection, when a
  command hangs in a driver, when the processor, a graphics card or the motherboard cannot be read, and when it gets far too hot although a program controls the fans: from 100 °C at the processor or 95 °C at
  the graphics card for 10 to 15 seconds. The bridge decides that by itself, even if the program hangs. It then refuses to set fans until it has
  cooled down (80 °C and 75 °C, for a minute).
- Updates are installed only if their signature fits the key built into the installed version.

## Honest limits

- A program that runs under your Windows account can talk to the bridge as this one does: read the sensors and set fans. The limits
  for the heat and the lowest speed of 30 % hold for it too, so it cannot switch a fan off, but it can keep one slow until
  it gets far too hot (and a few fans do not turn at 30 % yet).
  A pump is no different to the bridge: that one never runs below 60 % is a rule of this program alone.
- In Auto the board or the graphics card decides, and may let a fan stand still, as without this program.
- If the bridge itself is ended by force (Task Manager, a crash of Windows), nobody hands the fans back. They keep their last speed until
  Windows restarts; until then even Auto may not bring back the board's own control.
- Many processors slow themselves down at 90 or 95 °C and so never reach the 100 °C from which the bridge steps in. Against overheating
  they rely on that protection of their own, as without this program.
- Others, many from Intel, may run at 100 °C under full load. The bridge cannot tell that from a fault: it then gives the fans back to the
  board until the processor has cooled down.
- PawnIO is a driver of its own maker. It gives programs with admin rights access to the hardware – that is its purpose, and why it stands
  here.
- The exe is not signed by a certificate authority, so Windows cannot tell you who made it. Download it only from the
  releases page of this repository or through the Windows Toolbox.

## Report a problem privately

Please do not open a public issue for a security problem. On GitHub, open the **Security** tab of this repository and choose
**Report a vulnerability**. Only the maintainers can read it.
