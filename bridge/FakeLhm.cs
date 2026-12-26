// A pretend LibreHardwareMonitor for the tests of LhmBridge.cs: as much of its interface as the bridge uses, with devices that
// misbehave. `cargo test` compiles it together with LhmBridge.cs and Emergency.cs (/define:FAKE) with the csc.exe of Windows and
// starts the result (src\bridge.rs). It touches no hardware, needs no admin rights and is not part of LhmBridge.exe.
//
// HM_FAKE names a folder. In log.txt there it writes what is done to the fans and when it is closed, one line each; a device
// cannot be read while there is a file with its id as name (_ for /). While there is a file "busy", another program holds the fan
// chip's bus ("held" is there as long as it really does). While there is a file "stuck", no fan can be handed back. With a file
// "card" there is a graphics card; without it looking for one fails.
using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Threading;

namespace LibreHardwareMonitor.Hardware
{
    public enum HardwareType { Motherboard, SuperIO, Cpu, GpuNvidia, GpuAmd, GpuIntel, Storage, Network, Psu, Cooler }
    public enum SensorType { Temperature, Fan, Control, Data }
    public enum ControlMode { Undefined, Software, Default }

    public class Identifier
    {
        readonly string text;
        public Identifier(string text) { this.text = text; }
        public override string ToString() { return text; }
    }

    public interface IControl
    {
        ControlMode ControlMode { get; }
        float MinSoftwareValue { get; }
        float MaxSoftwareValue { get; }
        ISensor Sensor { get; }
        void SetDefault();
        void SetSoftware(float value);
    }

    public interface ISensor
    {
        Identifier Identifier { get; }
        SensorType SensorType { get; }
        string Name { get; }
        float? Value { get; }
        IControl Control { get; }
    }

    public interface IHardware
    {
        Identifier Identifier { get; }
        HardwareType HardwareType { get; }
        string Name { get; }
        IHardware Parent { get; }
        IHardware[] SubHardware { get; }
        ISensor[] Sensors { get; }
        void Update();
    }

    static class Lab
    {
        static readonly string Dir = Environment.GetEnvironmentVariable("HM_FAKE");

        public static void Log(string line)
        {
            lock (Dir) File.AppendAllText(Path.Combine(Dir, "log.txt"), line + "\n");
        }

        public static bool Fails(string id)
        {
            return Is(id.Replace('/', '_'));
        }

        public static bool Is(string file)
        {
            return File.Exists(Path.Combine(Dir, file));
        }

        // The mutex LHM shares with other programs, and one of those.
        static readonly Mutex Bus = new Mutex(false, "Local\\WindowsToolbox." + Path.GetFileName(Dir));

        public static void StartOtherProgram()
        {
            new Thread(() =>
            {
                string held = Path.Combine(Dir, "held");
                while (true)
                {
                    if (Is("busy"))
                    {
                        Bus.WaitOne();
                        File.WriteAllText(held, "");
                        while (Is("busy")) Thread.Sleep(5);
                        File.Delete(held);
                        Bus.ReleaseMutex();
                    }
                    Thread.Sleep(5);
                }
            }) { IsBackground = true }.Start();
        }

        // Like LHM: waits 10 ms, else does nothing without a word – and gives the mutex back only if all goes well.
        public static void WithBus(Action work)
        {
            if (!Bus.WaitOne(10)) return;
            work();
            Bus.ReleaseMutex();
        }
    }

    class Fan : IControl
    {
        readonly Sensor sensor;
        readonly float min, max;
        public Fan(Sensor sensor, float min, float max) { this.sensor = sensor; this.min = min; this.max = max; }
        public ControlMode ControlMode { get; private set; }
        public float MinSoftwareValue { get { return min; } }
        public float MaxSoftwareValue { get { return max; } }
        public ISensor Sensor { get { return sensor; } }

        float speed;

        // Like LHM's Control: only a change gets to the fan, and what did not get there is a change no more.
        public void SetDefault()
        {
            if (ControlMode == ControlMode.Default) return;
            ControlMode = ControlMode.Default;
            Lab.WithBus(() =>
            {
                if (Lab.Is("stuck")) throw new IndexOutOfRangeException("the chip gave no answer");
                Lab.Log(sensor.Identifier + " default");
            });
        }

        public void SetSoftware(float value)
        {
            if (ControlMode == ControlMode.Software && value == speed) return;
            ControlMode = ControlMode.Software;
            speed = value;
            Lab.WithBus(() => Lab.Log(sensor.Identifier + " " + value.ToString(CultureInfo.InvariantCulture)));
        }
    }

    class Sensor : ISensor
    {
        public Identifier Identifier { get; private set; }
        public SensorType SensorType { get; private set; }
        public string Name { get; private set; }
        public float? Value { get; private set; }
        public IControl Control { get; set; }

        public Sensor(string id, SensorType type, string name, float value)
        {
            Identifier = new Identifier(id);
            SensorType = type;
            Name = name;
            Value = value;
        }
    }

    class Device : IHardware
    {
        public readonly List<Sensor> List = new List<Sensor>();
        public IHardware[] Sub = new IHardware[0];
        public Identifier Identifier { get; private set; }
        public HardwareType HardwareType { get; private set; }
        public string Name { get; private set; }
        public IHardware Parent { get; set; }
        public IHardware[] SubHardware { get { return Sub; } }
        public ISensor[] Sensors { get { return List.ToArray(); } }

        public Device(string id, HardwareType type, string name)
        {
            Identifier = new Identifier(id);
            HardwareType = type;
            Name = name;
        }

        public void Update()
        {
            // Under the bus, which is then not given back.
            Lab.WithBus(() =>
            {
                if (HardwareType == HardwareType.Psu || Lab.Fails(Identifier.ToString())) throw new IOException("the device does not answer");
            });
        }
    }

    // Like the real one: once it is open, switching a group on looks for its devices and adds them.
    public class Computer
    {
        readonly List<IHardware> hardware = new List<IHardware>();
        readonly ManualResetEvent closed = new ManualResetEvent(false);
        volatile bool adding;
        bool open;

        [DllImport("kernel32.dll")]
        static extern uint SetErrorMode(uint mode);

        public Computer()
        {
            // A bridge that crashes ends without a message from Windows.
            SetErrorMode(3);
            Lab.StartOtherProgram();
            // Here "NaN" is a number; in German it would only be a word.
            Thread.CurrentThread.CurrentCulture = CultureInfo.InvariantCulture;
            // The bridge loads DiskInfoToolkit by its name: the one below.
            AppDomain.CurrentDomain.AssemblyResolve += (sender, e) => new AssemblyName(e.Name).Name == "DiskInfoToolkit" ? Assembly.GetExecutingAssembly() : null;
        }

        public IList<IHardware> Hardware { get { lock (hardware) return hardware.ToArray(); } }

        void Add(Device device)
        {
            if (!open) throw new InvalidOperationException("the bridge switches the groups on after Open");
            lock (hardware) hardware.Add(device);
        }

        public bool IsCpuEnabled
        {
            get { return false; }
            set
            {
                var cpu = new Device("/amdcpu/0", HardwareType.Cpu, "Pretend processor");
                cpu.List.Add(new Sensor("/amdcpu/0/temperature/0", SensorType.Temperature, "Core (Tctl/Tdie)", 52));
                Add(cpu);
            }
        }

        // Looking for the graphics cards fails, or there is one, whose driver lets its fan go down to 20 %.
        public bool IsGpuEnabled
        {
            get { return false; }
            set
            {
                if (!Lab.Is("card")) throw new DllNotFoundException("no driver");
                var card = new Device("/gpu-nvidia/0", HardwareType.GpuNvidia, "Pretend graphics card");
                card.List.Add(new Sensor("/gpu-nvidia/0/temperature/0", SensorType.Temperature, "GPU Core", 45));
                var fan = new Sensor("/gpu-nvidia/0/control/0", SensorType.Control, "GPU Fan", 30);
                fan.Control = new Fan(fan, 20, 100);
                card.List.Add(fan);
                Add(card);
            }
        }

        // A cooler on USB: a fan without a minimum, one that cannot do more than 25 %, and one with a higher minimum.
        public bool IsControllerEnabled
        {
            get { return false; }
            set
            {
                var cooler = new Device("/cooler/0", HardwareType.Cooler, "Pretend cooler");
                float[] min = { 0, 0, 45 }, max = { 100, 25, 100 };
                for (int i = 0; i < 3; i++)
                {
                    var fan = new Sensor("/cooler/0/control/" + i, SensorType.Control, "Fan #" + (i + 1), 30);
                    fan.Control = new Fan(fan, min[i], max[i]);
                    cooler.List.Add(fan);
                }
                Add(cooler);
            }
        }

        // Two fans, and one whose upper limit is not a number.
        public bool IsMotherboardEnabled
        {
            get { return false; }
            set
            {
                var board = new Device("/motherboard", HardwareType.Motherboard, "Pretend motherboard");
                var chip = new Device("/lpc/0", HardwareType.SuperIO, "Pretend fan chip") { Parent = board };
                for (int i = 0; i < 3; i++)
                {
                    var fan = new Sensor("/lpc/0/control/" + i, SensorType.Control, "Fan Control #" + (i + 1), 30);
                    fan.Control = new Fan(fan, 0, i == 2 ? float.NaN : 100);
                    chip.List.Add(fan);
                }
                board.Sub = new IHardware[] { chip };
                Add(board);
            }
        }

        // Its Update fails (Device.Update), like a power supply whose USB connection cannot be opened.
        public bool IsPsuEnabled
        {
            get { return false; }
            set
            {
                var psu = new Device("/psu/0", HardwareType.Psu, "Pretend power supply");
                psu.List.Add(new Sensor("/psu/0/temperature/0", SensorType.Temperature, "Temperature", 40));
                Add(psu);
            }
        }

        // Fails while it is added, like a battery that gives no name.
        public bool IsBatteryEnabled { get { return false; } set { throw new NullReferenceException("no name"); } }

        // Neither the device nor its sensor has a name.
        public bool IsNetworkEnabled
        {
            get { return false; }
            set
            {
                var card = new Device("/nic/0", HardwareType.Network, null);
                card.List.Add(new Sensor("/nic/0/data/0", SensorType.Data, null, 7));
                Add(card);
            }
        }

        // Takes far longer than any test, and fails when everything is closed under it.
        public bool IsStorageEnabled
        {
            get { return false; }
            set
            {
                adding = true;
                if (closed.WaitOne(20000)) throw new ObjectDisposedException("Mutexes");
                adding = false;
            }
        }

        public void Open() { open = true; }

        public void Close()
        {
            Lab.Log(adding ? "closed while a group was added" : "closed");
            closed.Set();
            // Time for the group to run into it.
            if (adding) Thread.Sleep(500);
        }
    }
}

namespace LibreHardwareMonitor.PawnIo
{
    public class RyzenSmu
    {
        public void ResolvePmTable(out uint version, out uint tableBase) { version = tableBase = 0; }
        public void UpdatePmTable() { }
        public long[] ReadPmTable(int size) { return new long[size]; }
        public void Close() { }
    }
}

namespace DiskInfoToolkit
{
    public class Smart
    {
        public object[] SmartAttributes { get { return new object[0]; } }
        public double Temperature { get; set; }
        public int? MeasuredPowerOnHours, DetectedPowerOnHours, TemperatureWarning, TemperatureCritical, Life, PowerOnCount, HostReads, HostWrites;
        public string DiskStatus = "Good";
    }

    public class Storage
    {
        readonly string model;
        public Storage(string model, double temperature) { this.model = model; Smart = new Smart { Temperature = temperature }; }
        public string Model { get { if (model == null) throw new IOException("no model"); return model; } }
        public void Update() { if (model == null || model == "Broken") throw new IOException("no answer"); }
        public Smart Smart { get; private set; }
        public int DriveNumber;
        public string Firmware = "1", SerialNumber = "2", BusType = "Nvme";
        public ulong TotalSize = 1000;
        public bool IsNVMe = true, IsSSD = true;
    }

    // A good one, one whose temperature is not a number, one that cannot be read, and one that does not even give its name.
    public static class StorageManager
    {
        public static List<Storage> Storages
        {
            get { return new List<Storage> { new Storage("Good", 35), new Storage("Odd", double.NaN), new Storage("Broken", 0), new Storage(null, 0) }; }
        }
    }
}
