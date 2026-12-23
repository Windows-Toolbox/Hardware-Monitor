// When the bridge takes the fans away from the program that set them: the decision alone, without LibreHardwareMonitor,
// a clock or a lock, so that it can be tested by itself (EmergencyTest.cs, run by `cargo test`).
//
// It is the last resort for a program that hangs, or sets the fans far too low. The monitor's own rule comes long before
// it: from the red limits on (90 °C for the processor, 83 °C for the graphics card, unless the user changed them) it runs
// the fans at 100 %.
static class Emergency
{
    // 100 °C is where many Intel processors slow themselves down. With too little cooling for a full load they can stay there:
    // then the board's own control takes over until it has cooled down. (Many Ryzens slow down at 90 or 95 °C already and so never
    // get here.)
    // Graphics cards hold themselves at 83 to 90 °C, so 95 °C at the core means the cooling does not work. The hot spot is
    // left out: on a healthy card it may be 100 °C and more.
    public const float CpuHot = 100, GpuHot = 95;
    // Cooled down: well below, or the fans would go back and forth.
    public const float CpuCool = 80, GpuCool = 75;
    // One reading can be a glitch, and a short peak is harmless: too hot is that many in a row, one every 5 seconds
    // (`Session.GuardEvery`), so 10 to 15 seconds. Cooled down is a whole minute.
    public const int HotReadings = 3, CoolReadings = 12;

    public struct State
    {
        // The fans are back with the board and the card, and nobody may set them.
        public bool HandedBack;
        // Which of the two it was. Only its own reading can say that it has cooled down.
        public bool ByCpu, ByGpu;
        // Readings in a row.
        public int CpuHotFor, GpuHotFor, CoolFor;
    }

    // One reading of both temperatures (null = unknown). `HandedBack` going from false to true: hand every fan back now.
    public static State Next(State s, float? cpu, float? gpu)
    {
        cpu = Real(cpu);
        gpu = Real(gpu);
        s.CpuHotFor = Count(s.CpuHotFor, cpu, CpuHot);
        s.GpuHotFor = Count(s.GpuHotFor, gpu, GpuHot);
        s.ByCpu |= s.CpuHotFor >= HotReadings;
        s.ByGpu |= s.GpuHotFor >= HotReadings;
        if (!s.HandedBack)
        {
            s.HandedBack = s.ByCpu || s.ByGpu;
            s.CoolFor = 0;
            return s;
        }
        bool cool = (cpu.HasValue ? cpu.Value <= CpuCool : !s.ByCpu) && (gpu.HasValue ? gpu.Value <= GpuCool : !s.ByGpu);
        s.CoolFor = cool ? s.CoolFor + 1 : 0;
        return s.CoolFor >= CoolReadings ? new State() : s;
    }

    // A reading that is missing changes nothing.
    static int Count(int before, float? value, float limit)
    {
        return !value.HasValue ? before : value.Value >= limit ? before + 1 : 0;
    }

    // What a sensor says when it says nothing: not a number, 0, or more than silicon survives.
    static float? Real(float? value)
    {
        return value.HasValue && value.Value > 0 && value.Value < 150 ? value : null;
    }
}
