// The test of Emergency.cs. `cargo test` compiles the two with the csc.exe of Windows and runs them (src\bridge.rs); it is
// not part of LhmBridge.exe. It ends with 0, or says what is wrong and ends with 1.
using System;

static class EmergencyTest
{
    static int failed;

    static void Check(bool right, string what)
    {
        if (right) return;
        failed++;
        Console.WriteLine("wrong: " + what);
    }

    static Emergency.State Feed(Emergency.State s, int times, float? cpu, float? gpu)
    {
        for (int i = 0; i < times; i++) s = Emergency.Next(s, cpu, gpu);
        return s;
    }

    static int Main()
    {
        var start = new Emergency.State();
        Check(!Feed(start, 1000, 99.9f, 94.9f).HandedBack, "just below both limits, for as long as it likes");
        Check(!Feed(start, 1000, null, null).HandedBack, "no readings are no heat");
        Check(!Feed(start, 1000, float.NaN, 0).HandedBack && !Feed(start, 1000, 255, float.PositiveInfinity).HandedBack, "nonsense is no reading");

        Check(!Feed(start, 2, 100, 50).HandedBack, "two readings are not enough");
        Check(Feed(start, 3, 100, 50).HandedBack, "the processor, the third time");
        Check(Feed(start, 3, 50, 95).HandedBack, "the graphics card, the third time");
        Check(Feed(start, 3, null, 95).HandedBack, "the graphics card, the processor unknown");
        Check(!Feed(Feed(Feed(start, 2, 105, 50), 1, 99, 50), 2, 105, 50).HandedBack, "in a row, not in total");
        Check(Feed(Feed(Feed(start, 2, 105, 50), 5, null, 50), 1, 105, 50).HandedBack, "a missing reading does not start the count again");
        Check(!Feed(Feed(start, 2, 105, 50), 2, 50, 99).HandedBack, "each counts for itself");

        var back = Feed(start, 3, 101, 50);
        Check(back.ByCpu && !back.ByGpu, "it was the processor");
        Check(Feed(back, 1000, 81, 50).HandedBack, "81 °C is not cool yet");
        Check(Feed(back, 11, 80, 75).HandedBack, "cool, but not long enough");
        Check(!Feed(back, 12, 80, 75).HandedBack, "cool for a minute: the fans may be set again");
        Check(Feed(Feed(Feed(back, 11, 60, 50), 1, 85, 50), 11, 60, 50).HandedBack, "the minute starts again");
        Check(Feed(back, 1000, null, 50).HandedBack, "the one that was too hot is unknown: not cool");
        Check(!Feed(back, 12, 60, null).HandedBack, "the other one is unknown: does not matter");
        Check(Feed(back, 1000, 60, 80).HandedBack, "the other one is warm: not yet");
        var again = Feed(Feed(back, 12, 60, 50), 2, 101, 50);
        Check(!again.HandedBack, "afterwards it counts from the beginning");
        Check(Feed(again, 1, 101, 50).HandedBack, "and hands back again");

        Console.WriteLine(failed == 0 ? "all right" : failed + " wrong");
        return failed == 0 ? 0 : 1;
    }
}
