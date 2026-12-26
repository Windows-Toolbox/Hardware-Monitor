# Changelog

## 2.1.0

After the update click **Set up** once more: this version brings a new bridge, and until then no values are read.

- **Displays:** a tab of its own with maker, model, size, resolution, refresh rate, HDR and more of every connected display – and a hint
  when a higher refresh rate is possible. They stand in “Hardware data” and its copy as well.
- **Names for devices:** in “Hardware data” every device can be given a name (right click or F2), for example the ones that are only called
  “USB device”.
- **Charts to look into:** a click into the chart of a value opens it large. Zoom with the mouse wheel, drag to move, double-click for
  the whole hour – with minimum, maximum and average of what you see. The values in the tab “Drives” have a chart now, too.
- **A better forecast of the power consumption:** weekdays and weekends apart, and with the usual course of the day. With only a few days
  logged it is calculated as before.
- **No fan on the motherboard runs below 30 %** any more. Curves with lower values are raised to it; only Auto lets a fan stand still.
- After an update of the Nvidia driver the GPU's temperature comes back by itself.
- The files in the folder `data` have names that say what is in them. The ones you have are taken over.

## 2.0.0

The first version made for everybody.

- CPU and GPU temperature as numbers in the taskbar, green, yellow or red – both, or only one of them.
- A detail window with almost every value of the hardware: now, minimum, maximum, and the last hour as a curve.
- Fan control for the graphics card and the motherboard: a curve or a fixed speed per fan, with names, groups and a check whether a
  fan follows at all.
- Safe with fans: 100 % from the red limit on, and back to automatic when the program ends, crashes, or something gets far too hot.
- Pumps can be marked: they never run slowly, and the program tells you when one stops.
- Power consumption with costs per hour, day, month and year – estimated, or measured by a smart plug.
- Health of the drives, and a forecast of how long an SSD will last.
- The names, serial numbers and drivers of your hardware, ready to copy, and a privacy mode that hides them.
- What holds processor and graphics card back right now, and the frames per second of the running game if you want.
- One click on “Set up” installs what is needed, one on “Uninstall” removes it. The program itself runs without admin rights.
