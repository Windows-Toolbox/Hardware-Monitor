// LhmBridge – the only part of the Hardware Monitor with admin rights (Toolbox\DESIGN.md 10).
//
// It loads LibreHardwareMonitorLib.dll (unchanged, from lhm\ next to this exe) and passes values on over a named
// pipe that only the logged-in user may open: one JSON object per line in, one per line out. It has no settings,
// no files and no window. It is started by the task \WindowsToolbox\hardware_monitor and lies, with LHM, in
// C:\Program Files\WindowsToolbox\hardware_monitor\, where only admins can write (kit::setup puts it there).
//
// Commands:
//   {"cmd":"open","groups":["IsCpuEnabled",…]}    the first switches LHM on with these groups (fast: CPU and GPU);
//                                                   later ones add groups in the background (the RAM takes ~8 s)
//   {"cmd":"read","types":["Cpu",…]}               values of these hardware types (missing = all), each updated.
//                                                   "errors": what could not be read or opened, "<device>: <why>"; such a
//                                                   device has no values. "blind": true while the fans must be left alone
//                                                   because of it (see below). "min" of a control: the slowest speed
//                                                   the bridge sets, not LHM's own (`Least`)
//   {"cmd":"set_fan","ids":["/…/control/0"],"pct":50}   take the fans of these Control sensors over
//                                                   – never slower than 30 %, except a graphics card's, which keep
//                                                   the minimum of their driver (`Least`)
//                                                   – refused with an error that begins with "too hot: " while the
//                                                   bridge has handed them back by itself (see below), and refused
//                                                   while it is blind
//   {"cmd":"release","ids":[…]}                    hand them back to the board / graphics card
//   {"cmd":"drives"}                               drive health through DiskInfoToolkit (the library LHM uses)
//   {"cmd":"pm_table"}                             the Ryzen SMU's PM table (limits and values of PPT, TDC, EDC …):
//                                                   asks the SMU to copy it to RAM (message 0x05), reads it, gives
//                                                   its version and the numbers – what they mean is worked out in
//                                                   ryzen.rs. Only AMD Ryzen; the monitor asks only while the CPU tab
//                                                   is shown.
//   {"cmd":"fps","on":true}                        the frames each process presented per second, through an ETW
//                                                   session (like PresentMon, nothing goes into the games); started
//                                                   on the first one, `"on":false` ends it again
// Every answer has "type": "ok", "values", "drives", "pm_table", "fps" or "error" (with "message").
//
// `LhmBridge.exe --hardware-data` is something else: no pipe, no LHM, no admin rights – the fixed data of the
// hardware from WMI (manufacturer, model, IDs, serial numbers, drivers) and DXCore (integrated GPU or a card) as one
// JSON object on stdout, then it ends. The detail window runs it for its tab "Hardware data"; what the values mean
// is worked out there (hardware_data.rs).
//
// Fans that were set go back to the board's or the card's automatic control:
//   - when the connection closes, for whatever reason, and before LHM is closed;
//   - when the processor or the graphics card gets far too hot although a program controls the fans (it hangs, or sets
//     them too low): then all of them, and "set_fan" is refused until it has cooled down or there is a new connection
//     – a new connection is a new bridge (Emergency.cs has the limits, `Session.Guard` does it);
//   - when a processor, a graphics card or the motherboard cannot be read (an error, not a value that is missing): nobody
//     knows then how hot it is. "set_fan" is refused until it can be read again (`Session.Blind`);
//   - when a command or the guard hangs in LHM or a driver, before the monitor ends the bridge for it;
//   - again and again, if it did not work (another program held the fan chip's bus, an error in LHM): `Session.Again`;
//   - when the bridge crashes.
// Only a bridge ended from outside (Task Manager) cannot do it: its fans keep their speed until Windows restarts. So
// kit::setup ends it only after the monitor has handed the fans back.
// Nobody connecting within a minute after the start ends the bridge too.
//
// Built by build.ps1 with the csc.exe that is part of Windows (.NET Framework 4, C# 5), together with Emergency.cs. The tests
// (src\bridge.rs) build it with /define:FAKE and FakeLhm.cs instead of LibreHardwareMonitor.
using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.IO.Pipes;
using System.Linq;
using System.Management;
using System.Reflection;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Principal;
using System.Text;
using System.Threading;
using System.Web.Script.Serialization;
using LibreHardwareMonitor.Hardware;

[assembly: AssemblyTitle("Hardware Monitor – sensors")]
[assembly: AssemblyProduct("Windows Toolbox")]

// Names other programs on this PC know too. The bridge of the tests runs beside the one in use: with names of its own it can
// neither end that one's FPS session nor hold up its fans.
static class Shared
{
#if FAKE
    public const string FpsSession = "WindowsToolbox-FPS-test";
    // Each test its own: they run side by side.
    public static readonly string FanBus = "Local\\WindowsToolbox." + Path.GetFileName(Environment.GetEnvironmentVariable("HM_FAKE"));
    static readonly string[] Buses = { FanBus };
#else
    public const string FpsSession = "WindowsToolbox-FPS", FanBus = "Global\\Access_ISABUS.HTP.Method";
    // The other mutexes LHM takes for a moment (Mutexes.cs).
    static readonly string[] Buses = { FanBus, "Global\\Access_PCI", "Global\\Access_EC", "Global\\RazerReadWriteGuardMutex", "Global\\Access_USB_Sensors" };
#endif

    // Lets go of a mutex, however often this thread has taken it.
    public static void Free(Mutex mutex)
    {
        try { while (true) mutex.ReleaseMutex(); }
        catch (ApplicationException) { }
    }

    // LHM has just thrown on this thread. It gives its mutexes back only when all goes well, and this process lives on: the
    // guard's thread and every other hardware program would be kept from that bus until it ends.
    public static void FreeAll()
    {
        foreach (string name in Buses)
            try { using (var mutex = Mutex.OpenExisting(name)) Free(mutex); }
            catch (Exception) { }
    }
}

static class Bridge
{
    const string Pipe = "windows-toolbox.hardware_monitor.bridge";
    const int ConnectWait = 60000;

    static string LhmDir;

    [DllImport("kernel32.dll")]
    static extern bool SetProcessShutdownParameters(uint level, uint flags);

    static int Main(string[] args)
    {
        LhmDir = Path.Combine(Path.GetDirectoryName(Assembly.GetExecutingAssembly().Location), "lhm");
        // LHM stays in its own folder, untouched; .NET looks for it there.
        AppDomain.CurrentDomain.AssemblyResolve += (sender, e) =>
        {
            string file = Path.Combine(LhmDir, new AssemblyName(e.Name).Name + ".dll");
            return File.Exists(file) ? Assembly.LoadFrom(file) : null;
        };
        if (Array.IndexOf(args, "--hardware-data") >= 0) return HardwareData.Print();
        // A test may give the pipe another name (`--pipe name`); the task never does.
        string name = Pipe;
        int at = Array.IndexOf(args, "--pipe");
        if (at >= 0 && at + 1 < args.Length) name = args[at + 1];
        // An FPS session left behind by a bridge that crashed would go on collecting.
        Fps.StopLeftOver();
        return Serve(name);
    }

    // Kept apart from Main: the first method that names an LHM type must be compiled after AssemblyResolve is set.
    [MethodImpl(MethodImplOptions.NoInlining)]
    static int Serve(string name)
    {
        var security = new PipeSecurity();
        security.AddAccessRule(new PipeAccessRule(WindowsIdentity.GetCurrent().User, PipeAccessRights.FullControl, AccessControlType.Allow));
        // Not over the network, not even with this user's password (the kit's pipes refuse that too).
        security.AddAccessRule(new PipeAccessRule(new SecurityIdentifier(WellKnownSidType.NetworkSid, null), PipeAccessRights.FullControl, AccessControlType.Deny));
        using (var pipe = new NamedPipeServerStream(name, PipeDirection.InOut, 1, PipeTransmissionMode.Byte, PipeOptions.Asynchronous, 65536, 65536, security))
        {
            var waiting = pipe.BeginWaitForConnection(null, null);
            if (!waiting.AsyncWaitHandle.WaitOne(ConnectWait)) return 2;
            pipe.EndWaitForConnection(waiting);
            var session = new Session();
            // A crash on any thread: Windows ends the process without running the `finally` below.
            AppDomain.CurrentDomain.UnhandledException += (sender, e) => session.HandBack(1000);
            // When the user signs out, Windows ends this one after the monitor (which has 0x280, like every program): the
            // monitor hands the fans back over this pipe.
            SetProcessShutdownParameters(0x180, 0);
            try
            {
                var reader = new StreamReader(pipe, new UTF8Encoding(false));
                var writer = new StreamWriter(pipe, new UTF8Encoding(false));
                writer.AutoFlush = true;
                string line;
                while ((line = reader.ReadLine()) != null)
                {
                    string answer;
                    try { answer = session.Handle(line); }
                    catch (Exception ex) { answer = Session.Json.Serialize(Session.Error(ex.GetType().Name + ": " + ex.Message)); }
                    writer.WriteLine(answer);
                }
            }
            // Any error, not only a broken pipe: one that nobody catches would skip the `finally`.
            catch (Exception) { }
            finally
            {
                session.Close();
            }
        }
        return 0;
    }
}

class Session
{
    public static readonly JavaScriptSerializer Json = new JavaScriptSerializer { MaxJsonLength = int.MaxValue };

    Computer pc;
    volatile bool opening;
    // The connection is gone: no further group is opened.
    volatile bool closing;
    // The groups that could not be opened, each with its reason: sent with every reading. Also its own lock.
    readonly List<string> openErrors = new List<string>();
    // The processor's or the graphics cards' group is among them.
    volatile bool heatUnknown;
    readonly PmTable pmTable = new PmTable();
    readonly Fps fps = new Fps();

    // The start of the error while the bridge has handed the fans back because of the heat (fans.rs `TOO_HOT`).
    const string TooHot = "too hot: ";
    // The guard looks this often while fans are controlled …
    const int GuardEvery = 5000;
    // … and reads the processor and the graphics cards itself only if nobody has done so in this time.
    static readonly long Fresh = 3 * Stopwatch.Frequency;
    // A command that is still running at this many looks after the first one that saw it hangs: 15 to 20 s. The monitor
    // ends the bridge after 30 s (bridge.rs `ANSWER_WAIT`), and then nobody could hand the fans back any more.
    const int HangsAfter = 3;
    // The same for the guard: a command that waits this long for it.
    const int GuardHangs = 15000;

    // LHM is made for one thread at a time: the commands and the guard hold this while they use it. (Not the second
    // "open", which adds groups for seconds – LHM itself takes care of that.)
    readonly object lhm = new object();
    // The controlled fans: the Control sensor's id and the control itself, so that handing them back needs no search
    // through the hardware, and no lock if it must do without one.
    readonly ConcurrentDictionary<string, IControl> taken = new ConcurrentDictionary<string, IControl>();
    // Those of them that should be back already, but LHM may not have got through to the fan: tried again (`Again`).
    readonly ConcurrentDictionary<string, bool> owed = new ConcurrentDictionary<string, bool>();
    // When the bus of the fan chip was waited for in vain (Stopwatch ticks, 0 = it was free the last time).
    long busyAt;
    // When each processor and graphics card was read last (Stopwatch ticks), by id. Under `lhm`, like the three below.
    readonly Dictionary<string, long> read = new Dictionary<string, long>();
    // The processors, graphics cards and motherboards that could not be read the last time, by id.
    readonly HashSet<string> unread = new HashSet<string>();
    Emergency.State heat;
    string why;
    // The guard's timer, while it is needed. Under a lock of its own: a command that hangs with `lhm` must not stop it.
    readonly object guarding = new object();
    Timer guard;
    // The command at work (its number, 0 = none), and the guard's looks at the same one.
    volatile int running;
    int commands, seen, looks;

    public static Dictionary<string, object> Error(string message)
    {
        return new Dictionary<string, object> { { "type", "error" }, { "message", message } };
    }

    // What went wrong, in one line. Reflection (a group's switch) wraps the error in one of its own.
    static string Why(Exception ex)
    {
        ex = ex.GetBaseException();
        return ex.GetType().Name + ": " + ex.Message;
    }

    static bool Real(float value)
    {
        return !float.IsNaN(value) && !float.IsInfinity(value);
    }

    static Dictionary<string, object> Ok()
    {
        return new Dictionary<string, object> { { "type", "ok" } };
    }

    public string Handle(string line)
    {
        running = ++commands;
        try { return Answer(line); }
        finally { running = 0; }
    }

    string Answer(string line)
    {
        var command = Json.Deserialize<Dictionary<string, object>>(line);
        object cmd;
        command.TryGetValue("cmd", out cmd);
        switch (cmd as string)
        {
            case "open": return Json.Serialize(Open(Strings(command, "groups")));
            case "read": return Json.Serialize(WithLhm(() => Read(command.ContainsKey("types") ? new HashSet<string>(Strings(command, "types")) : null)));
            case "set_fan": return Json.Serialize(WithLhm(() => SetFan(Strings(command, "ids"), Convert.ToSingle(command["pct"]))));
            case "release": return Json.Serialize(WithLhm(() => Release(Strings(command, "ids"))));
            case "drives": return Json.Serialize(Drives.Read());
            case "pm_table": return Json.Serialize(WithLhm(() => pc == null ? Error("not open") : pmTable.Read(pc)));
            case "fps": return Json.Serialize(command.ContainsKey("on") && Convert.ToBoolean(command["on"]) ? fps.Read() : fps.Stop());
            default: return Json.Serialize(Error("unknown command: " + cmd));
        }
    }

    // Alone with LHM. If the guard does not let go of it, the guard itself hangs in a driver and can watch over nothing any
    // more: then this thread hands the fans back.
    Dictionary<string, object> WithLhm(Func<Dictionary<string, object>> work)
    {
        if (!Monitor.TryEnter(lhm, GuardHangs))
        {
            HandBack(0);
            Environment.Exit(3);
        }
        try { return work(); }
        finally { Monitor.Exit(lhm); }
    }

    static List<string> Strings(Dictionary<string, object> command, string key)
    {
        var list = new List<string>();
        object value;
        if (command.TryGetValue(key, out value) && value is System.Collections.IEnumerable)
            foreach (var item in (System.Collections.IEnumerable)value) list.Add(Convert.ToString(item));
        return list;
    }

    // Each group by itself: one that fails while it looks for its devices must not keep the others away, and on the thread that
    // adds the later ones an error nobody catches would end the bridge.
    void Enable(Computer computer, List<string> groups)
    {
        foreach (string group in groups)
        {
            if (closing) return;
            try
            {
                // Older LHM versions do not know every group.
                PropertyInfo property = typeof(Computer).GetProperty(group);
                if (property != null && property.PropertyType == typeof(bool)) property.SetValue(computer, true, null);
            }
            catch (Exception ex)
            {
                Shared.FreeAll();
                if (group == "IsCpuEnabled" || group == "IsGpuEnabled") heatUnknown = true;
                lock (openErrors) openErrors.Add(group + ": " + Why(ex));
            }
        }
    }

    Dictionary<string, object> Open(List<string> groups)
    {
        var answer = Ok();
        if (pc == null)
        {
            // Opened without any group; an open one adds each as soon as it is switched on.
            var empty = new Computer();
            empty.Open();
            pc = empty;
            Enable(pc, groups);
            answer["elevated"] = new WindowsPrincipal(WindowsIdentity.GetCurrent()).IsInRole(WindowsBuiltInRole.Administrator);
            answer["version"] = typeof(Computer).Assembly.GetName().Version.ToString();
            return answer;
        }
        // The rest in the background: reading the CPU and GPU goes on meanwhile.
        opening = true;
        var computer = pc;
        new Thread(() =>
        {
            try { Enable(computer, groups); }
            finally { opening = false; }
        }) { IsBackground = true }.Start();
        return answer;
    }

    static IEnumerable<IHardware> Walk(IHardware hw)
    {
        yield return hw;
        foreach (var sub in hw.SubHardware)
            foreach (var h in Walk(sub)) yield return h;
    }

    IEnumerable<IHardware> All()
    {
        if (pc == null) yield break;
        foreach (var top in pc.Hardware)
            foreach (var hw in Walk(top)) yield return hw;
    }

    Dictionary<string, object> Read(HashSet<string> types)
    {
        // Asked before the devices: the other way round the last groups could be ready in between, and be missing in an answer
        // that says everything is open.
        bool still = opening;
        var hardware = new List<object>();
        var errors = new List<string>();
        lock (openErrors) errors.AddRange(openErrors);
        if (pc != null)
        {
            foreach (var top in pc.Hardware)
            {
                if (types != null && !types.Contains(top.HardwareType.ToString())) continue;
                foreach (var hw in Walk(top)) hardware.Add(Values(hw, errors));
            }
        }
        Again();
        return new Dictionary<string, object> {
            { "type", "values" }, { "opening", still }, { "hardware", hardware }, { "errors", errors }, { "blind", Blind } };
    }

    // One device. One that cannot be read must not take the others along: it stays in the list (its sub-devices need their
    // parent), but without any value – an old temperature would mislead the fan curves.
    Dictionary<string, object> Values(IHardware hw, List<string> errors)
    {
        string id = hw.Identifier.ToString();
        var sensors = new List<object>();
        try
        {
            Update(hw);
            foreach (var s in hw.Sensors)
            {
                float? value = s.Value;
                if (!value.HasValue || !Real(value.Value)) continue;
                var sensor = new Dictionary<string, object> {
                    { "id", s.Identifier.ToString() }, { "type", s.SensorType.ToString() }, { "name", s.Name ?? "" }, { "value", value.Value } };
                // NaN is no JSON: it would make the whole answer unreadable.
                if (s.Control != null && HasLimits(s.Control))
                    sensor["control"] = new Dictionary<string, object> {
                        { "min", Least(s.Control) }, { "max", s.Control.MaxSoftwareValue }, { "mode", s.Control.ControlMode.ToString() } };
                sensors.Add(sensor);
            }
            unread.Remove(id);
        }
        catch (Exception ex)
        {
            sensors.Clear();
            errors.Add(id + ": " + Why(ex));
            Unreadable(hw);
        }
        return new Dictionary<string, object> {
            { "id", id }, { "type", hw.HardwareType.ToString() }, { "name", hw.Name ?? "" },
            { "parent", hw.Parent == null ? null : hw.Parent.Identifier.ToString() }, { "sensors", sensors } };
    }

    static bool HasLimits(IControl control)
    {
        return Real(control.MinSoftwareValue) && Real(control.MaxSoftwareValue);
    }

    // Slower than this no program gets a fan through the bridge: it must not be able to stop one. To stand still a fan has to be
    // handed back (Auto).
    const float Slowest = 30;

    // The slowest speed `SetFan` sets, for a control with limits: whatever is not on a graphics card gets the limit – headers of the
    // board, coolers and controllers on USB. A graphics card keeps its driver's minimum. Never above what the control can do.
    static float Least(IControl control)
    {
        float min = control.MinSoftwareValue;
        return OnBoard(control) ? Math.Max(min, Math.Min(Slowest, control.MaxSoftwareValue)) : min;
    }

    // Something the fans depend on cannot be read: nobody may set them. (Any other device, a power supply for one, has nothing
    // to do with them.)
    bool Blind
    {
        get { return heatUnknown || unread.Count > 0; }
    }

    // This device could not be read. If it says how hot it is, or has the fans on it, every fan goes back (`Again`, at the end of
    // the same reading): the monitor may follow another temperature and would not notice.
    void Unreadable(IHardware hw)
    {
        Shared.FreeAll();
        if (Temperature(hw) == null && hw.HardwareType != HardwareType.Motherboard && hw.HardwareType != HardwareType.SuperIO) return;
        unread.Add(hw.Identifier.ToString());
    }

    // After every reading, the monitor's and the guard's: the fans nobody may control now go back, and those whose way back did
    // not work are tried again.
    void Again()
    {
        bool all = Blind || heat.HandedBack;
        var back = taken.Where(t => all || owed.ContainsKey(t.Key)).Select(t => t.Value).ToList();
        if (back.Count > 0) Back(back);
    }

    List<IControl> Controls(List<string> ids)
    {
        var wanted = new HashSet<string>(ids);
        var found = new List<IControl>();
        foreach (var hw in All())
            foreach (var s in hw.Sensors)
                if (s.Control != null && wanted.Contains(s.Identifier.ToString())) found.Add(s.Control);
        return found;
    }

    Dictionary<string, object> SetFan(List<string> ids, float pct)
    {
        if (heat.HandedBack) return Error(TooHot + why);
        if (Blind) return Error("a processor, a graphics card or the motherboard cannot be read");
        // Math.Min and Math.Max below would hand it through to the fan.
        if (!Real(pct)) return Error("the speed is not a number");
        var controls = Controls(ids);
        if (controls.Count != ids.Count) return Error("not every fan control was found");
        if (!controls.All(HasLimits)) return Error("a fan control without limits");
        bool busy = false;
        try
        {
            // With the bus, like the way back: else LHM may do nothing, without a word, and the same speed told once more (100 %
            // because it is hot) is no change to it – the fan would never get it.
            WithBus(controls, free =>
            {
                foreach (var c in controls)
                {
                    if (!free && OnBoard(c)) { busy = true; continue; }
                    string id = c.Sensor.Identifier.ToString();
                    float value = Math.Max(Least(c), Math.Min(c.MaxSoftwareValue, pct));
                    taken[id] = c;
                    c.SetSoftware(value);
                    bool gone;
                    owed.TryRemove(id, out gone);
                }
            });
        }
        catch (Exception) { Shared.FreeAll(); throw; }
        finally
        {
            // Also if one of them failed: the others are set.
            lock (guarding)
                if (guard == null && taken.Count > 0) guard = new Timer(Guard, null, GuardEvery, Timeout.Infinite);
        }
        return busy ? Error("another program keeps the fan chip busy") : Ok();
    }

    Dictionary<string, object> Release(List<string> ids)
    {
        Back(Controls(ids));
        return ids.Any(owed.ContainsKey) ? Error("the fan chip did not take it – the bridge goes on trying") : Ok();
    }

    // Everything but a graphics card.
    static bool OnBoard(IControl control)
    {
        return !control.Sensor.Identifier.ToString().StartsWith("/gpu");
    }

    // LHM waits only 10 ms for the bus of the motherboard's fan chip and then does nothing, without a word, and HWiNFO and
    // others use that bus too. So this takes the mutex they share first: LHM, on the same thread, then always gets it.
    // `work` is told whether it does. Without a fan of the board nobody waits, and hardly anybody just after it was in vain: a
    // program that never lets go would hold up the taskbar for seconds, fan by fan.
    void WithBus(List<IControl> controls, Action<bool> work)
    {
        Mutex bus = null;
        bool free = true;
        try
        {
            if (controls.Any(OnBoard))
                try
                {
                    bus = Mutex.OpenExisting(Shared.FanBus);
                    bool lately = busyAt != 0 && Stopwatch.GetTimestamp() - busyAt < Fresh;
                    free = bus.WaitOne(lately ? 50 : 2000);
                    if (free) busyAt = 0;
                    else if (!lately) busyAt = Stopwatch.GetTimestamp();
                }
                // Its owner ended without giving it back: now it is ours. No such mutex: nobody to wait for.
                catch (Exception) { }
            work(free);
        }
        finally
        {
            if (bus != null)
            {
                Shared.Free(bus);
                bus.Dispose();
            }
        }
    }

    // Hands these back. One LHM did not surely get through to stays in `taken`, so that the guard goes on, and is `owed`.
    void Back(List<IControl> controls)
    {
        WithBus(controls, free =>
        {
            // The graphics card last: if its driver hangs, the board's fans are back already.
            foreach (var c in controls.OrderBy(x => !OnBoard(x)))
            {
                string id = c.Sensor.Identifier.ToString();
                bool sure = free || !OnBoard(c);
                // One that fails must not keep the others from it.
                try
                {
                    // To LHM this one is back already, and it would do nothing: taken once more first, at full speed.
                    if (sure && owed.ContainsKey(id)) c.SetSoftware(Real(c.MaxSoftwareValue) ? c.MaxSoftwareValue : 100);
                    c.SetDefault();
                }
                catch (Exception) { sure = false; }
                if (!sure)
                {
                    if (taken.ContainsKey(id)) owed[id] = true;
                    continue;
                }
                IControl gone;
                taken.TryRemove(id, out gone);
                bool was;
                owed.TryRemove(id, out was);
            }
        });
    }

    // The last chance: every controlled fan back. Waits at most `wait` ms for a command that uses LHM, then does without: one that hangs
    // must not be able to prevent it.
    public void HandBack(int wait)
    {
        busyAt = 0;
        bool mine = Monitor.TryEnter(lhm, wait);
        try { Back(taken.Values.ToList()); }
        finally { if (mine) Monitor.Exit(lhm); }
    }

    // ---------- the guard: looks every few seconds while fans are controlled, or until it has cooled down ----------

    // On a thread of the timer, which is set again only when a look is over: never two at a time.
    void Guard(object nothing)
    {
        bool again = true;
        try { again = Look(); }
        catch (Exception) { }
        lock (guarding)
        {
            if (guard == null) return;
            // A fan may have been set since the look.
            if (again || taken.Count > 0) guard.Change(GuardEvery, Timeout.Infinite);
            else { guard.Dispose(); guard = null; }
        }
    }

    // True: look again.
    bool Look()
    {
        int now = running;
        looks = now != 0 && now == seen ? looks + 1 : 0;
        seen = now;
        if (looks >= HangsAfter && taken.Count > 0)
        {
            HandBack(500);
            // The monitor finds the connection gone and starts a new bridge, as after a crash.
            Environment.Exit(3);
        }
        // A command is reading at the moment: next time.
        if (!Monitor.TryEnter(lhm)) return true;
        try
        {
            if (taken.Count == 0 && !heat.HandedBack)
            {
                heat = new Emergency.State();
                return false;
            }
            float? cpu, gpu;
            Temperatures(out cpu, out gpu);
            bool before = heat.HandedBack;
            heat = Emergency.Next(heat, cpu, gpu);
            if (heat.HandedBack && !before)
                why = string.Format("processor {0} °C, graphics card {1} °C – every fan is back with the board and the card until it has cooled down", Whole(cpu), Whole(gpu));
            Again();
            return true;
        }
        finally { Monitor.Exit(lhm); }
    }

    static string Whole(float? value)
    {
        return value.HasValue ? Math.Round(value.Value).ToString() : "?";
    }

    void Update(IHardware hw)
    {
        hw.Update();
        if (Temperature(hw) != null) read[hw.Identifier.ToString()] = Stopwatch.GetTimestamp();
    }

    // The sensors that count, the first that exists: the same as in sensors.rs, and "Core (Tdie)" for the processors whose
    // Tctl is higher than their temperature. null: neither a processor nor a graphics card.
    static string[] Temperature(IHardware hw)
    {
        switch (hw.HardwareType)
        {
            case HardwareType.Cpu: return new[] { "Core (Tdie)", "Core (Tctl/Tdie)", "CPU Package", "Core Max", "Core Average" };
            case HardwareType.GpuNvidia:
            case HardwareType.GpuAmd:
            case HardwareType.GpuIntel: return new[] { "GPU Core" };
            default: return null;
        }
    }

    // The hottest processor and the hottest graphics card. The monitor reads the processor every 2 s while it controls
    // fans; that value is taken, so that its power and load (worked out from one reading to the next) stay right.
    void Temperatures(out float? cpu, out float? gpu)
    {
        cpu = gpu = null;
        foreach (var hw in All())
        {
            string[] names = Temperature(hw);
            if (names == null) continue;
            float? value = null;
            try
            {
                long last;
                if (!read.TryGetValue(hw.Identifier.ToString(), out last) || Stopwatch.GetTimestamp() - last > Fresh) Update(hw);
                foreach (string name in names)
                {
                    foreach (var s in hw.Sensors)
                        if (value == null && s.SensorType == SensorType.Temperature && s.Name == name) value = s.Value;
                    if (value != null) break;
                }
            }
            // The others are still looked at.
            catch (Exception) { Unreadable(hw); continue; }
            if (value == null) continue;
            if (hw.HardwareType == HardwareType.Cpu) cpu = cpu == null ? value : Math.Max(cpu.Value, value.Value);
            else gpu = gpu == null ? value : Math.Max(gpu.Value, value.Value);
        }
    }

    // The connection is gone: first every fan back, then the rest is closed (LHM hands back once more what it set).
    public void Close()
    {
        closing = true;
        HandBack(5000);
        // One more try for those that did not get through.
        if (!owed.IsEmpty) HandBack(5000);
        lock (guarding)
        {
            if (guard != null) guard.Dispose();
            guard = null;
        }
        try { fps.Stop(); } catch (Exception) { }
        // Groups are still being added (the RAM alone takes seconds): LHM must not be closed under them, and waiting would keep the
        // pipe from the next bridge. The process ends now and takes them along.
        if (opening) return;
        // The guard hangs with it: nothing left to do, the process ends without closing LHM.
        if (!Monitor.TryEnter(lhm, 5000)) return;
        try
        {
            try { pmTable.Close(); } catch (Exception) { }
            if (pc == null) return;
            pc.Close();
            pc = null;
        }
        finally { Monitor.Exit(lhm); }
    }
}

// The Ryzen SMU's PM table through the PawnIO module LHM brings along (`LibreHardwareMonitor.PawnIo.RyzenSmu`, public
// in LHM 0.9.6) – no driver of our own. LHM itself reads the table only for the versions it has a layout for (on a
// 5800X3D, version 0x380905, it does not), so this asks for it itself: once the version and the address (SMU messages
// 0x08 and 0x06, which LHM sends at its start too), then on each command "copy the table to RAM" (0x05) and a read of
// that RAM page. 0x05 changes no setting; Ryzen Master, HWiNFO and ZenTimings send it all the time. The module takes
// the PCI mutex (Global\Access_PCI) that LHM, HWiNFO and others share for each message.
class PmTable
{
    // Floats handed on: 600 (2400 bytes) cover every Zen 2/3 table (the largest, 0x380805, has 0x8F0 bytes).
    const int Qwords = 300;
    // The start of an error that may go away by itself (the monitor asks again; ryzen.rs `BUSY`).
    const string Busy = "busy: ";

    LibreHardwareMonitor.PawnIo.RyzenSmu smu;
    uint version;
    string failed;

    public Dictionary<string, object> Read(Computer pc)
    {
        if (failed != null) return Session.Error(failed);
        if (smu == null)
        {
            bool ryzen = false;
            foreach (var hw in pc.Hardware)
                if (hw.HardwareType == HardwareType.Cpu && hw.Identifier.ToString().StartsWith("/amdcpu/")) ryzen = true;
            if (!ryzen) { failed = "no AMD processor"; return Session.Error(failed); }
            try
            {
                smu = new LibreHardwareMonitor.PawnIo.RyzenSmu();
                uint tableBase;
                smu.ResolvePmTable(out version, out tableBase);
                // The module answers with zeros when it cannot (an older Ryzen, a newer one it does not know).
                if (version == 0 || tableBase == 0) failed = "the SMU gave no PM table";
            }
            catch (TimeoutException ex)
            {
                // Another program held the PCI mutex for 5 s: tried again on the next command.
                Close();
                return Session.Error(Busy + ex.Message);
            }
            catch (Exception ex)
            {
                failed = "PawnIO RyzenSMU: " + ex.Message;
            }
            if (failed != null)
            {
                Close();
                return Session.Error(failed);
            }
        }
        float[] table;
        try
        {
            table = Fetch();
            // The first "copy" after the PC started is often refused by the SMU (ZenStates-Core says so too, HWiNFO
            // sends it again) – the table in RAM is then still empty. A second one a moment later works.
            if (Empty(table))
            {
                Thread.Sleep(10);
                table = Fetch();
            }
        }
        catch (TimeoutException ex)
        {
            return Session.Error(Busy + ex.Message);
        }
        var values = new List<object>(table.Length);
        foreach (float f in table) values.Add(float.IsNaN(f) || float.IsInfinity(f) ? 0f : f);
        return new Dictionary<string, object> { { "type", "pm_table" }, { "version", version }, { "values", values } };
    }

    float[] Fetch()
    {
        smu.UpdatePmTable();
        long[] read = smu.ReadPmTable(Qwords);
        var table = new float[read.Length * 2];
        Buffer.BlockCopy(read, 0, table, 0, read.Length * 8);
        return table;
    }

    static bool Empty(float[] table)
    {
        for (int i = 0; i < Math.Min(16, table.Length); i++)
            if (table[i] != 0) return false;
        return true;
    }

    public void Close()
    {
        if (smu != null) smu.Close();
        smu = null;
    }
}

// Frames per second like PresentMon, but only the number: a real-time ETW session on the events a program sends when
// it presents a frame – DXGI (DirectX 10–12) and Direct3D 9 at the end of Present, the graphics kernel (DxgKrnl) for
// everything else (Vulkan, OpenGL). Nothing goes into the games, so no anti-cheat sees anything of it. Per process
// the times of the last 2 seconds are kept; a process that presents through DXGI or D3D9 is counted by those
// events only (its frames reach the kernel too). Which process is the game decides the monitor.
//
// The structures are written into raw memory at their offsets for 64 bits (the bridge runs as a 64-bit process on
// 64-bit Windows; on 32-bit it refuses).
class Fps
{
    const string Name = Shared.FpsSession;
    static readonly Guid Dxgi = new Guid("CA11C036-0102-4A2D-A6AD-F03CFED5D3C9");
    static readonly Guid D3d9 = new Guid("783ACA0A-790E-4D7F-8451-AA850511C6B9");
    static readonly Guid DxgKrnl = new Guid("802EC45A-1E99-4B83-9920-87C98277BA9D");
    // Present_Stop of DXGI (43) and D3D9 (2). Of DxgKrnl: Flip_Info (168, a flip in exclusive fullscreen), PresentHistory_Start
    // (171) and PresentHistoryDetailed_Start (215, the same on newer Windows) – PresentMon counts these too. Each has its
    // own times, and the busiest counts: a frame may come as more than one of them.
    const ushort DxgiPresentStop = 43, D3d9PresentStop = 2;
    static readonly ushort[] KernelEvents = { 168, 171, 215 };
    // Success codes that mean "nothing was shown" (the window is hidden): not a frame.
    const uint DxgiOccluded = 0x087A0001, D3dOccluded = 0x08760868;

    // One buffer for all processors: the events come in the order they happened (with one buffer per processor a game
    // thread that moves between them would deliver its frames out of order).
    const uint WnodeFlagTracedGuid = 0x00020000, RealTimeMode = 0x100, NoPerProcessorBuffering = 0x10000000, ControlStop = 1;
    const uint ProcessTraceRealTime = 0x100, ProcessTraceRawTimestamp = 0x1000, ProcessTraceEventRecord = 0x10000000;
    const int PropertiesSize = 120 + 2 * 64;

    [DllImport("advapi32.dll", CharSet = CharSet.Unicode)]
    static extern uint StartTraceW(out ulong handle, string name, IntPtr properties);
    [DllImport("advapi32.dll", CharSet = CharSet.Unicode)]
    static extern uint ControlTraceW(ulong handle, string name, IntPtr properties, uint code);
    [DllImport("advapi32.dll")]
    static extern uint EnableTraceEx2(ulong handle, ref Guid provider, uint control, byte level, ulong any, ulong all, uint timeout, IntPtr parameters);
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern ulong OpenTraceW(IntPtr logfile);
    [DllImport("advapi32.dll")]
    static extern uint ProcessTrace(ulong[] handles, uint count, IntPtr start, IntPtr end);
    [DllImport("advapi32.dll")]
    static extern uint CloseTrace(ulong handle);

    [UnmanagedFunctionPointer(CallingConvention.Winapi)]
    delegate void RecordCallback(IntPtr record);

    // The times of one kind of event of one process (QPC ticks), not relying on their order.
    class Times
    {
        public readonly List<long> List = new List<long>();
        public long Newest;

        public void Add(long t)
        {
            List.Add(t);
            if (t > Newest) Newest = t;
            // Kept short between two readings (a reading trims it to 2 s anyway).
            if (List.Count > 4096) Trim();
        }

        public void Trim()
        {
            long from = Newest - 2 * Second;
            List.RemoveAll(t => t < from);
        }
    }

    class Frames
    {
        public readonly Times Runtime = new Times();
        public readonly Times[] Kernel = { new Times(), new Times(), new Times() };
    }

    // Kept here, not only in unmanaged memory: the garbage collector must not take the delegate away.
    static RecordCallback callback;
    static readonly object gate = new object();
    static readonly Dictionary<int, Frames> frames = new Dictionary<int, Frames>();
    static readonly long Second = Stopwatch.Frequency;

    ulong session, trace;
    IntPtr logfile, loggerName;
    Thread consumer;
    volatile uint consumerResult;
    string failed;
    // Process names by id – looked up once, outside the lock the events wait for.
    readonly Dictionary<int, string> names = new Dictionary<int, string>();

    static IntPtr Properties()
    {
        IntPtr p = Marshal.AllocHGlobal(PropertiesSize);
        for (int i = 0; i < PropertiesSize; i++) Marshal.WriteByte(p, i, 0);
        Marshal.WriteInt32(p, 0, PropertiesSize);        // Wnode.BufferSize
        Marshal.WriteInt32(p, 40, 1);                    // Wnode.ClientContext: QueryPerformanceCounter
        Marshal.WriteInt32(p, 44, (int)WnodeFlagTracedGuid);
        Marshal.WriteInt32(p, 48, 16);                   // BufferSize in KB
        Marshal.WriteInt32(p, 52, 4);                    // MinimumBuffers
        Marshal.WriteInt32(p, 56, 16);                   // MaximumBuffers
        Marshal.WriteInt32(p, 64, (int)(RealTimeMode | NoPerProcessorBuffering)); // LogFileMode
        Marshal.WriteInt32(p, 68, 1);                    // FlushTimer: 1 s
        Marshal.WriteInt32(p, 116, 120);                 // LoggerNameOffset
        return p;
    }

    // Ends a session of our name, ours or one left behind.
    public static void StopLeftOver()
    {
        IntPtr p = Properties();
        try { ControlTraceW(0, Name, p, ControlStop); }
        catch (Exception) { }
        finally { Marshal.FreeHGlobal(p); }
    }

    // Started if needed; the frames per second of each process that presented in the last seconds.
    public Dictionary<string, object> Read()
    {
        // The session was ended from outside, or ProcessTrace gave up: started again on a later command.
        if (consumer != null && !consumer.IsAlive)
        {
            string why = "the FPS session ended (ProcessTrace: " + consumerResult + ")";
            Stop();
            return Session.Error(why);
        }
        if (session == 0 && failed == null) Start();
        if (failed != null)
        {
            string why = failed;
            // Tried again on the next command (a game's anti-cheat may have refused it for a while).
            failed = null;
            return Session.Error(why);
        }
        var counted = new List<KeyValuePair<int, double>>();
        long now = Stopwatch.GetTimestamp();
        lock (gate)
        {
            var gone = new List<int>();
            foreach (var pair in frames)
            {
                // DXGI/D3D9 if the process presents that way, else the busiest of the kernel's events.
                Times times = pair.Value.Runtime;
                if (times.List.Count == 0)
                    foreach (Times k in pair.Value.Kernel)
                        if (k.List.Count > times.List.Count) times = k;
                // Nothing for 3 s (the events come once a second): the game ended or waits.
                if (times.List.Count == 0 || now - times.Newest > 3 * Second) { gone.Add(pair.Key); continue; }
                times.Trim();
                if (times.List.Count < 2) continue;
                long oldest = long.MaxValue;
                foreach (long t in times.List) oldest = Math.Min(oldest, t);
                double seconds = (double)(times.Newest - oldest) / Second;
                if (seconds <= 0) continue;
                counted.Add(new KeyValuePair<int, double>(pair.Key, Math.Round((times.List.Count - 1) / seconds, 1)));
            }
            foreach (int pid in gone) frames.Remove(pid);
        }
        var list = new List<object>();
        var seen = new HashSet<int>();
        foreach (var c in counted)
        {
            string name;
            if (!names.TryGetValue(c.Key, out name)) names[c.Key] = name = ProcessName(c.Key);
            seen.Add(c.Key);
            list.Add(new Dictionary<string, object> { { "pid", c.Key }, { "fps", c.Value }, { "name", name } });
        }
        foreach (int pid in new List<int>(names.Keys))
            if (!seen.Contains(pid)) names.Remove(pid);
        return new Dictionary<string, object> { { "type", "fps" }, { "processes", list } };
    }

    static string ProcessName(int pid)
    {
        try { using (var p = Process.GetProcessById(pid)) return p.ProcessName + ".exe"; }
        catch (Exception) { return null; }
    }

    void Start()
    {
        if (IntPtr.Size != 8) { failed = "FPS need the 64-bit bridge"; return; }
        StopLeftOver();
        IntPtr p = Properties();
        try
        {
            uint error = StartTraceW(out session, Name, p);
            if (error != 0) { session = 0; failed = "StartTrace: error " + error; return; }
            // The session's own GUID, for EnableTraceEx2.
            byte[] guid = new byte[16];
            Marshal.Copy(new IntPtr(p.ToInt64() + 24), guid, 0, 16);
            var source = new Guid(guid);
            error = Enable(session, Dxgi, 0x8000000000000002UL, new[] { DxgiPresentStop }, source);
            if (error == 0) error = Enable(session, D3d9, 0x8000000000000002UL, new[] { D3d9PresentStop }, source);
            if (error == 0) error = Enable(session, DxgKrnl, 0x8000001UL, KernelEvents, source);
            if (error != 0) { failed = "EnableTraceEx2: error " + error; Stop(); return; }
        }
        finally { Marshal.FreeHGlobal(p); }

        callback = OnRecord;
        loggerName = Marshal.StringToHGlobalUni(Name);
        logfile = Marshal.AllocHGlobal(448);
        for (int i = 0; i < 448; i++) Marshal.WriteByte(logfile, i, 0);
        Marshal.WriteIntPtr(logfile, 8, loggerName);
        Marshal.WriteInt32(logfile, 28, (int)(ProcessTraceRealTime | ProcessTraceRawTimestamp | ProcessTraceEventRecord));
        Marshal.WriteIntPtr(logfile, 424, Marshal.GetFunctionPointerForDelegate(callback));
        trace = OpenTraceW(logfile);
        if (trace == ulong.MaxValue) { trace = 0; failed = "OpenTrace: error " + Marshal.GetLastWin32Error(); Stop(); return; }
        ulong handle = trace;
        // ProcessTrace blocks until the session ends.
        consumerResult = 0;
        consumer = new Thread(() => { try { consumerResult = ProcessTrace(new[] { handle }, 1, IntPtr.Zero, IntPtr.Zero); } catch (Exception) { } }) { IsBackground = true };
        consumer.Start();
    }

    // One provider, only these events (EVENT_FILTER_TYPE_EVENT_ID), all levels.
    static uint Enable(ulong session, Guid provider, ulong keywords, ushort[] ids, Guid source)
    {
        int filterSize = 4 + 2 * ids.Length;
        IntPtr filter = Marshal.AllocHGlobal(filterSize);
        IntPtr descriptor = Marshal.AllocHGlobal(16);
        IntPtr parameters = Marshal.AllocHGlobal(48);
        try
        {
            Marshal.WriteByte(filter, 0, 1);                       // FilterIn
            Marshal.WriteByte(filter, 1, 0);
            Marshal.WriteInt16(filter, 2, (short)ids.Length);
            for (int i = 0; i < ids.Length; i++) Marshal.WriteInt16(filter, 4 + 2 * i, (short)ids[i]);
            Marshal.WriteInt64(descriptor, 0, filter.ToInt64());   // Ptr
            Marshal.WriteInt32(descriptor, 8, filterSize);         // Size
            Marshal.WriteInt32(descriptor, 12, unchecked((int)0x80000200)); // EVENT_FILTER_TYPE_EVENT_ID
            for (int i = 0; i < 48; i++) Marshal.WriteByte(parameters, i, 0);
            Marshal.WriteInt32(parameters, 0, 2);                  // ENABLE_TRACE_PARAMETERS_VERSION_2
            Marshal.Copy(source.ToByteArray(), 0, new IntPtr(parameters.ToInt64() + 12), 16);
            Marshal.WriteInt64(parameters, 32, descriptor.ToInt64());
            Marshal.WriteInt32(parameters, 40, 1);                 // FilterDescCount
            return EnableTraceEx2(session, ref provider, 1, 5, keywords, 0, 0, parameters);
        }
        finally
        {
            Marshal.FreeHGlobal(parameters);
            Marshal.FreeHGlobal(descriptor);
            Marshal.FreeHGlobal(filter);
        }
    }

    // On the consumer's thread, once per event – must never throw.
    static void OnRecord(IntPtr record)
    {
        try
        {
            ushort id = (ushort)Marshal.ReadInt16(record, 40);
            int pid = Marshal.ReadInt32(record, 12);
            long time = Marshal.ReadInt64(record, 16);
            byte[] provider = new byte[16];
            Marshal.Copy(new IntPtr(record.ToInt64() + 24), provider, 0, 16);
            var from = new Guid(provider);
            int kind;  // -1 DXGI/D3D9, else the index in KernelEvents
            if (from == Dxgi && id == DxgiPresentStop || from == D3d9 && id == D3d9PresentStop)
            {
                // Result (the HRESULT of Present) is the first field.
                IntPtr data = Marshal.ReadIntPtr(record, 96);
                if (data == IntPtr.Zero || (ushort)Marshal.ReadInt16(record, 86) < 4) return;
                uint result = (uint)Marshal.ReadInt32(data);
                if ((int)result < 0 || result == DxgiOccluded || result == D3dOccluded) return;
                kind = -1;
            }
            else if (from == DxgKrnl && (kind = Array.IndexOf(KernelEvents, id)) >= 0) { }
            else return;
            lock (gate)
            {
                Frames f;
                if (!frames.TryGetValue(pid, out f)) frames[pid] = f = new Frames();
                if (kind < 0)
                {
                    f.Runtime.Add(time);
                    // The kernel's events of a process that presents through DXGI or D3D9 are not needed.
                    foreach (Times k in f.Kernel) k.List.Clear();
                }
                else if (f.Runtime.List.Count == 0) f.Kernel[kind].Add(time);
            }
        }
        catch (Exception) { }
    }

    public Dictionary<string, object> Stop()
    {
        if (session != 0)
        {
            IntPtr p = Properties();
            try { ControlTraceW(session, null, p, ControlStop); }
            finally { Marshal.FreeHGlobal(p); }
            session = 0;
        }
        if (trace != 0)
        {
            CloseTrace(trace);
            trace = 0;
        }
        if (consumer != null)
        {
            consumer.Join(2000);
            consumer = null;
        }
        if (logfile != IntPtr.Zero) { Marshal.FreeHGlobal(logfile); logfile = IntPtr.Zero; }
        if (loggerName != IntPtr.Zero) { Marshal.FreeHGlobal(loggerName); loggerName = IntPtr.Zero; }
        lock (gate) frames.Clear();
        names.Clear();
        return new Dictionary<string, object> { { "type", "ok" } };
    }
}

// Drive health like CrystalDiskInfo, through DiskInfoToolkit (shipped with LHM). Only raw facts – what is "good",
// "caution" or "bad" is decided in the monitor. `dynamic`, because the library's types change between versions.
static class Drives
{
    static object Number(dynamic value)
    {
        if (value == null) return null;
        try
        {
            double number = Convert.ToDouble(value);
            // Neither is JSON: one of them would make the whole answer unreadable.
            return double.IsNaN(number) || double.IsInfinity(number) ? null : (object)number;
        }
        catch (Exception) { return null; }
    }

    static string Text(dynamic value)
    {
        return value == null ? "" : Convert.ToString(value).Trim();
    }

    public static Dictionary<string, object> Read()
    {
        var drives = new List<object>();
        var errors = new List<string>();
        Type manager = Type.GetType("DiskInfoToolkit.StorageManager, DiskInfoToolkit");
        if (manager == null) return Session.Error("DiskInfoToolkit could not be loaded");
        dynamic storages = manager.GetProperty("Storages").GetValue(null, null);
        foreach (dynamic s in storages)
        {
            try
            {
                s.Update();
                dynamic smart = s.Smart;
                var attributes = new List<object>();
                foreach (dynamic a in smart.SmartAttributes)
                    attributes.Add(new Dictionary<string, object> {
                        { "id", (int)a.Attribute.ID }, { "name", Text(a.Info.Name) }, { "kind", Text(a.Info.Type) },
                        { "current", (int)a.Attribute.CurrentValue }, { "worst", (int)a.Attribute.WorstValue },
                        { "threshold", (int)a.Attribute.Threshold }, { "raw", (ulong)a.Attribute.RawValueULong } });
                object hours = Number(smart.MeasuredPowerOnHours);
                if (hours == null || (double)hours == 0) hours = Number(smart.DetectedPowerOnHours);
                drives.Add(new Dictionary<string, object> {
                    { "number", (int)s.DriveNumber }, { "model", Text(s.Model) }, { "firmware", Text(s.Firmware) },
                    { "serial", Text(s.SerialNumber) }, { "size", Number(s.TotalSize) }, { "bus", Text(s.BusType) },
                    { "nvme", (bool)s.IsNVMe }, { "ssd", (bool)s.IsSSD }, { "status", Text(smart.DiskStatus) },
                    { "temp", Number(smart.Temperature) }, { "temp_warning", Number(smart.TemperatureWarning) },
                    { "temp_critical", Number(smart.TemperatureCritical) }, { "life", Number(smart.Life) },
                    { "hours", hours }, { "count", Number(smart.PowerOnCount) }, { "reads", Number(smart.HostReads) },
                    { "writes", Number(smart.HostWrites) }, { "attributes", attributes } });
            }
            catch (Exception ex)
            {
                // Its name may be what fails.
                string model = "?";
                try { model = Text(s.Model); } catch (Exception) { }
                errors.Add(model + ": " + ex.Message);
            }
        }
        return new Dictionary<string, object> { { "type", "drives" }, { "drives", drives }, { "errors", errors } };
    }
}

// The fixed data of the hardware for the window's tab "Hardware data" (`--hardware-data`): the WMI rows as they are
// (every value as text, or null) and what DXCore says about each GPU. No LHM type is named here.
static class HardwareData
{
    static readonly JavaScriptSerializer Json = new JavaScriptSerializer { MaxJsonLength = int.MaxValue };

    // name, WMI namespace, query – the names are what hardware_data.rs asks for.
    static readonly string[][] Queries = {
        new[] { "processor", @"root\cimv2", "SELECT Name, Manufacturer, ProcessorId, NumberOfCores, NumberOfLogicalProcessors, MaxClockSpeed, SocketDesignation, L2CacheSize, L3CacheSize FROM Win32_Processor" },
        new[] { "video", @"root\cimv2", "SELECT Name, PNPDeviceID, DriverVersion, DriverDate FROM Win32_VideoController" },
        new[] { "board", @"root\cimv2", "SELECT Manufacturer, Product, Version, SerialNumber FROM Win32_BaseBoard" },
        new[] { "bios", @"root\cimv2", "SELECT Manufacturer, SMBIOSBIOSVersion, ReleaseDate FROM Win32_BIOS" },
        new[] { "memory", @"root\cimv2", "SELECT Manufacturer, PartNumber, SerialNumber, BankLabel, DeviceLocator, Capacity, Speed, ConfiguredClockSpeed, SMBIOSMemoryType, FormFactor FROM Win32_PhysicalMemory" },
        new[] { "disks", @"root\Microsoft\Windows\Storage", "SELECT DeviceId, FriendlyName, SerialNumber, FirmwareVersion, Size, BusType, MediaType FROM MSFT_PhysicalDisk" },
        new[] { "net_kinds", @"root\StandardCimv2", "SELECT PnPDeviceID, NdisPhysicalMedium FROM MSFT_NetAdapter" },
        new[] { "network", @"root\cimv2", "SELECT Name, PNPDeviceID, MACAddress FROM Win32_NetworkAdapter WHERE PhysicalAdapter = TRUE" },
        new[] { "sound", @"root\cimv2", "SELECT Name, PNPDeviceID FROM Win32_SoundDevice" },
        new[] { "usb", @"root\cimv2", "SELECT Name, Manufacturer, PNPDeviceID FROM Win32_PnPEntity WHERE PNPDeviceID LIKE 'USB%'" },
    };

    public static int Print()
    {
        var stdout = new StreamWriter(Console.OpenStandardOutput(), new UTF8Encoding(false));
        stdout.Write(Json.Serialize(Read()));
        stdout.Flush();
        return 0;
    }

    static Dictionary<string, object> Read()
    {
        var wmi = new Dictionary<string, object>();
        var errors = new List<string>();
        foreach (var q in Queries)
        {
            var rows = new List<object>();
            try
            {
                using (var searcher = new ManagementObjectSearcher(q[1], q[2]))
                    foreach (ManagementBaseObject obj in searcher.Get())
                    {
                        var row = new Dictionary<string, object>();
                        foreach (PropertyData p in obj.Properties)
                            row[p.Name] = p.Value == null ? null : Convert.ToString(p.Value, System.Globalization.CultureInfo.InvariantCulture);
                        rows.Add(row);
                    }
            }
            catch (Exception ex)
            {
                errors.Add(q[0] + ": " + ex.Message);
            }
            wmi[q[0]] = rows;
        }
        var gpus = new List<object>();
        try { Gpus(gpus); }
        catch (Exception ex) { errors.Add("dxcore: " + ex.Message); }
        return new Dictionary<string, object> { { "wmi", wmi }, { "gpus", gpus }, { "computer", Environment.MachineName }, { "errors", errors } };
    }

    // ---------- DXCore: is a GPU part of the processor, an external one (eGPU) or a card? The name doesn't tell
    // ("Intel Arc Graphics" is integrated, "Intel Arc A770" a card). Missing before Windows 10 2004.
    [DllImport("dxcore.dll")]
    static extern int DXCoreCreateAdapterFactory(ref Guid riid, out IntPtr factory);

    delegate int CreateAdapterList(IntPtr self, uint count, ref Guid attribute, ref Guid riid, out IntPtr list);
    delegate int GetAdapter(IntPtr self, uint index, ref Guid riid, out IntPtr adapter);
    delegate uint GetAdapterCount(IntPtr self);
    delegate int GetProperty(IntPtr self, uint property, UIntPtr size, IntPtr buffer);
    delegate uint Release(IntPtr self);

    // Method no. `n` of a COM object, counted as in dxcore_interface.h (0–2: QueryInterface, AddRef, Release).
    static T Method<T>(IntPtr obj, int n) where T : class
    {
        IntPtr vtable = Marshal.ReadIntPtr(obj);
        return Marshal.GetDelegateForFunctionPointer(Marshal.ReadIntPtr(vtable, n * IntPtr.Size), typeof(T)) as T;
    }

    static void Gpus(List<object> gpus)
    {
        var factoryId = new Guid("78ee5945-c36e-4b13-a669-005dd11c0f06");
        var compute = new Guid("248e2800-a793-4724-abaa-23a6de1be090");
        var listId = new Guid("526c7776-40e9-459b-b711-f32ad76dfc28");
        var adapterId = new Guid("f0db4c7f-fe5a-42a2-bd62-f2a6cf6fc83e");
        IntPtr factory, list;
        if (DXCoreCreateAdapterFactory(ref factoryId, out factory) != 0) return;
        try
        {
            if (Method<CreateAdapterList>(factory, 3)(factory, 1, ref compute, ref listId, out list) != 0) return;
            try
            {
                uint count = Method<GetAdapterCount>(list, 4)(list);
                IntPtr buffer = Marshal.AllocHGlobal(16);
                try
                {
                    for (uint i = 0; i < count; i++)
                    {
                        IntPtr adapter;
                        if (Method<GetAdapter>(list, 3)(list, i, ref adapterId, out adapter) != 0) continue;
                        try
                        {
                            var property = Method<GetProperty>(adapter, 6);
                            // 3 = HardwareID: vendor, device, subsystem, revision
                            if (property(adapter, 3, (UIntPtr)16, buffer) != 0) continue;
                            uint vendor = (uint)Marshal.ReadInt32(buffer), device = (uint)Marshal.ReadInt32(buffer, 4), subsys = (uint)Marshal.ReadInt32(buffer, 8);
                            Marshal.WriteByte(buffer, 0, 0);
                            property(adapter, 12, (UIntPtr)1, buffer); // IsIntegrated
                            bool integrated = Marshal.ReadByte(buffer) != 0;
                            Marshal.WriteByte(buffer, 0, 0);
                            property(adapter, 13, (UIntPtr)1, buffer); // IsDetachable
                            bool detachable = Marshal.ReadByte(buffer) != 0;
                            gpus.Add(new Dictionary<string, object> {
                                { "vendor", vendor.ToString("X4") }, { "device", device.ToString("X4") }, { "subsys", subsys.ToString("X8") },
                                { "integrated", integrated }, { "detachable", detachable } });
                        }
                        finally { Method<Release>(adapter, 2)(adapter); }
                    }
                }
                finally { Marshal.FreeHGlobal(buffer); }
            }
            finally { Method<Release>(list, 2)(list); }
        }
        finally { Method<Release>(factory, 2)(factory); }
    }
}
