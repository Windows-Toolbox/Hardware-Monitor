# Hardware Monitor

Shows the temperature of processor and graphics card as numbers in the taskbar, and almost every other value of your PC in a window.

It is a small program for Windows that runs in the background, on its own or in the
[Windows Toolbox](https://github.com/Windows-Toolbox/Toolbox).

## What it can do

- **Taskbar:** CPU and GPU temperature as numbers in green, yellow or red. A click on one opens the detail window.
- **Detail window:** temperatures, load, clocks, voltages, fans, memory, drives and network, each with its minimum, its maximum and
  its last hour. A click opens that hour as a chart to zoom into. Also a privacy mode for screenshots, and the names and serial
  numbers of your hardware, ready to copy – with names of your own for devices if you like.
- **Fans:** a curve or a fixed speed for the graphics card and the motherboard's fan headers. Off until you switch a fan to it.
- **Power:** how much energy the PC uses and what it costs – estimated, or measured by a smart plug (so far the Anker SOLIX Smart
  Plug Gen 2, over the home network).
- **Drives:** their health like in CrystalDiskInfo, and a forecast of how long an SSD will last.
- **Displays:** size, resolution, refresh rate, HDR – and a hint when a higher refresh rate is possible.
- **FPS:** the frames per second of the running game as a tile, if you switch it on. Nothing goes into the game.
- German and English.

## Install

- **With the Windows Toolbox:** open **Get programs** and choose Hardware Monitor.
- **Without it:** download the zip from the [releases page](https://github.com/Windows-Toolbox/Hardware-Monitor/releases), unpack it into a folder
  of its own that can stay (not inside *Program Files*) and double-click `HardwareMonitor.exe`.

**Windows blocked it?** The exe is not signed (signing costs money), so Windows SmartScreen may warn at the first start:
*More info → Run anyway*.

## What it needs

- Windows 11, 64-bit. Windows 10 should work but has not been tested, nor have virtual PCs and remote desktops. If **Smart App Control**
  is on in Windows 11, it may block the program, because it is not signed.
- Once, admin rights: Windows hands out most sensor values only to a driver. **Set up** takes care of it (see the first steps).
- Internet for **Set up**, and winget for it (the “App Installer”, part of Windows 11 and of an up-to-date Windows 10).

## Kurz auf Deutsch

Zeigt die Temperatur von Prozessor und Grafikkarte als Zahlen in der Taskleiste und fast alle anderen Werte des PCs in einem Fenster. Das Programm gibt es ganz auf Deutsch, es läuft allein oder in der
[Windows Toolbox](https://github.com/Windows-Toolbox/Toolbox).

1. In der Toolbox unter **Programme holen** Hardware Monitor wählen – oder das Zip von der
   [Release-Seite](https://github.com/Windows-Toolbox/Hardware-Monitor/releases) laden, in einen eigenen Ordner entpacken (nicht unter *Programme*) und
   `HardwareMonitor.exe` doppelklicken. Warnt Windows beim ersten Start: *Weitere Informationen → Trotzdem ausführen*.
2. Auf der Seite des Programms **Einrichten** klicken. Windows fragt einmal nach Admin-Rechten, weil es die meisten Messwerte nur an einen
   Treiber herausgibt.
3. **Starten** und **Temperaturen in der Taskleiste** einschalten.

Zum Entfernen: erst im Reiter **Einrichtung** auf **Deinstallieren** klicken, dann das Programm beenden und seinen Ordner löschen.

## First steps

1. Open the program's page: in the Toolbox, or **Settings** in the menu of its tray icon.
2. Click **Set up**. Windows asks for admin rights once. This is what it does:
   - it downloads and installs the driver [PawnIO](https://pawnio.eu) (GPL-2.0,
     [source](https://github.com/namazso/PawnIO)) with winget,
   - it downloads [LibreHardwareMonitor](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor) (MPL-2.0), the library
     that reads the sensors, from its releases page and checks that it is exactly the expected file,
   - it puts LibreHardwareMonitor and a small part of this program, the “bridge”, into
     `C:\Program Files\WindowsToolbox\hardware_monitor\` and registers a task that starts the bridge. Only this bridge has admin
     rights, the program itself has none.
3. **Start** the program.
4. The two numbers appear with the switch **Temperatures in the taskbar**. Windows 11 first hides new icons behind the **^** – drag
   them out of there into the taskbar.
5. Switch on **Start with Windows** if you always want it.

After an update the page may ask for **Set up** once more. That happens when the new version brings a new bridge.

## Good to know

- **Which icons:** for **Temperatures in the taskbar** you choose both, only CPU or only GPU. The switch **Icon in the taskbar** turns off
  everything the program shows there; you then reach it through the Toolbox or with a double-click on its exe.
- **What it can read depends on the PC.** LibreHardwareMonitor does not know every motherboard, and a laptop often shows neither fans nor
  voltages. What is not there is not shown.
- **Fans:** only the ones you set are touched, and on the motherboard none runs below 30 % (some fans need more than that to turn). From the red temperature limit on they run at 100 %. When the program quits or crashes,
  the board or the graphics card takes over again. It also does if something gets far too hot (processor 100 °C, graphics card
  95 °C), until it has cooled down. Do not let two programs control the same fan.
- **Ending the bridge by force** (`LhmBridge.exe` in Task Manager) is the one case in which a fan keeps its last speed. Then restart
  Windows: before that, even Auto may not bring back the board's own control.
- **The power consumption is an estimate** without a smart plug: processor and graphics card are measured, the rest is a number you
  set on the page.
- **Your own values and tabs** in the detail window: `detail_window.json` in the program's folder; its `help` at the top explains
  the format. An update of the program replaces this file, so keep a copy.

## Uninstall

1. Click **Uninstall** in the tab **Setup** of the program's page. It removes the bridge, LibreHardwareMonitor and the task; Windows asks for
   admin rights once.
2. If you want to remove the driver too: Windows' *Settings → Apps → Installed apps → PawnIO → Uninstall*. The program leaves it there because other
   programs (FanControl, LibreHardwareMonitor) may use it.
3. Switch **Start with Windows** off and choose **Quit** in the menu of the tray icon.
4. Delete the folder of the program. Your settings and logs are in there, too.

Deleted the folder first? The Toolbox finds what is left under *Settings → Clean up and uninstall*. Without the Toolbox: download the
program again and click **Uninstall**.

## More

| File | For | What is in it |
|---|---|---|
| [README.md](https://github.com/Windows-Toolbox/Hardware-Monitor/blob/main/README.md) | Users | What it can do, how to install and remove it |
| [CHANGELOG.md](https://github.com/Windows-Toolbox/Hardware-Monitor/blob/main/CHANGELOG.md) | Users | What is new in each version; the section of a version also goes into the text of its release |
| [RELEASE.md](https://github.com/Windows-Toolbox/Hardware-Monitor/blob/main/RELEASE.md) | Users | The installation text that stands on every release page |
| [SECURITY.md](https://github.com/Windows-Toolbox/Hardware-Monitor/blob/main/SECURITY.md) | Careful users | What it changes on your PC, where it goes online, how to report a security problem |
| [DEVELOPING.md](https://github.com/Windows-Toolbox/Hardware-Monitor/blob/main/DEVELOPING.md) | Developers | Building, testing, how it is put together, open ideas |
| [LICENSE](https://github.com/Windows-Toolbox/Hardware-Monitor/blob/main/LICENSE) | Everybody | MIT: anyone may use the code, without warranty |
