using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Net;
using System.Net.Sockets;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Windows.Forms;

// Listen to the Precision Touchpad collection only. Windows keeps handling its own gestures.
internal static class TouchpadPan
{
    internal const ushort Digitizer = 0x0d;
    internal const ushort Touchpad = 0x05;
    internal const int Success = 0x00110000;
    internal const uint Error = uint.MaxValue;
    internal const uint DeviceInfo = 0x2000000b;
    internal const uint PreparsedData = 0x20000005;
    internal const uint RawInput = 0x10000003;
    internal const int GestureContacts = 3;
    // Retain the existing synchronization names for the launcher and rollback.
    private const string StopEvent = @"Local\KomorebiFourFingerPanStop";

    [STAThread]
    private static int Main(string[] args)
    {
        if (args.Length == 1 && args[0] == "--self-test")
            return SystemTest.Run();
        if (args.Length == 1 && args[0] == "--self-test-link")
            return PanStream.TestConnection();
        if (args.Length == 1 && args[0] == "--stop")
        {
            EventWaitHandle existing;
            if (EventWaitHandle.TryOpenExisting(StopEvent, out existing))
                using (existing) existing.Set();
            return 0;
        }

        bool probe = args.Length == 2 && args[0] == "--probe";
        string statusPath = probe ? args[1] :
            Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "status.txt");
        bool ownsMutex;
        using (var mutex = new Mutex(true, @"Local\KomorebiFourFingerPan", out ownsMutex))
        {
            if (!ownsMutex)
                return 0;
            try
            {
                using (var stop = new EventWaitHandle(false, EventResetMode.ManualReset, StopEvent))
                using (var window = new InputWindow(statusPath, probe))
                {
                    IntPtr hwnd = window.Handle;
                    var listener = ThreadPool.RegisterWaitForSingleObject(stop,
                        delegate { PostMessage(hwnd, 0x10, IntPtr.Zero, IntPtr.Zero); }, null,
                        Timeout.Infinite, true);
                    try { Application.Run(); }
                    finally { listener.Unregister(null); }
                }
                return 0;
            }
            catch (Exception ex)
            {
                TouchpadPan.WriteDiagnostic(statusPath, "error: " + ex.Message);
                return 1;
            }
        }
    }

    internal static void WriteDiagnostic(string path, string content)
    {
        try { File.WriteAllText(path, content); }
        catch (IOException) { }
        catch (UnauthorizedAccessException) { }
    }

    [StructLayout(LayoutKind.Sequential)]
    internal struct Registration
    {
        public ushort Page, Usage;
        public uint Flags;
        public IntPtr Window;
    }

    [StructLayout(LayoutKind.Sequential)]
    internal struct RawDevice
    {
        public IntPtr Handle;
        public uint Type;
    }

    // These layouts match HIDP_CAPS and HIDP_VALUE_CAPS in the Windows SDK's hidpi.h.
    [StructLayout(LayoutKind.Explicit, Size = 64)]
    internal struct Caps
    {
        [FieldOffset(0)] public ushort Usage;
        [FieldOffset(2)] public ushort Page;
        [FieldOffset(48)] public ushort InputValues;
    }

    [StructLayout(LayoutKind.Explicit, Size = 72)]
    internal struct ValueCap
    {
        [FieldOffset(0)] public ushort Page;
        [FieldOffset(2)] public byte ReportId;
        [FieldOffset(6)] public ushort Link;
        [FieldOffset(12)] public byte IsRange;
        [FieldOffset(32)] public uint UnitExponent;
        [FieldOffset(36)] public uint Unit;
        [FieldOffset(40)] public int LogicalMin;
        [FieldOffset(44)] public int LogicalMax;
        [FieldOffset(48)] public int PhysicalMin;
        [FieldOffset(52)] public int PhysicalMax;
        [FieldOffset(56)] public ushort UsageMin;
        [FieldOffset(58)] public ushort UsageMax;

        public bool Matches(ushort page, ushort usage)
        {
            return Page == page && (IsRange == 0 ? UsageMin == usage : UsageMin <= usage && usage <= UsageMax);
        }
    }

    [DllImport("user32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static extern bool RegisterRawInputDevices(Registration[] devices, uint count, uint size);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool PostMessage(IntPtr hwnd, uint message, IntPtr wParam, IntPtr lParam);

    [DllImport("user32.dll", SetLastError = true)]
    internal static extern uint GetRawInputDeviceList([Out] RawDevice[] devices, ref uint count, uint size);

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    internal static extern uint GetRawInputDeviceInfo(IntPtr device, uint command, IntPtr data, ref uint size);

    [DllImport("user32.dll", SetLastError = true)]
    internal static extern uint GetRawInputData(IntPtr handle, uint command, IntPtr data, ref uint size, uint header);

    [DllImport("hid.dll")]
    internal static extern int HidP_GetCaps(IntPtr data, out Caps caps);

    [DllImport("hid.dll")]
    internal static extern int HidP_GetValueCaps(int reportType, [Out] ValueCap[] values, ref ushort count, IntPtr data);

    [DllImport("hid.dll")]
    internal static extern int HidP_GetUsageValue(int reportType, ushort page, ushort link, ushort usage,
        out uint value, IntPtr data, IntPtr report, uint length);

    [DllImport("hid.dll")]
    internal static extern int HidP_GetUsages(int reportType, ushort page, ushort link, [Out] ushort[] usages,
        ref uint count, IntPtr data, IntPtr report, uint length);
}

internal sealed class InputWindow : NativeWindow, IDisposable
{
    private const int Input = 0xff, DeviceChange = 0xfe, Close = 0x10;
    private const int BufferSize = 64 * 1024;
    private const uint HeaderSize = 24; // The executable targets x64.
    private readonly IntPtr buffer = Marshal.AllocHGlobal(BufferSize);
    private readonly Dictionary<IntPtr, PrecisionPad> devices = new Dictionary<IntPtr, PrecisionPad>();
    private readonly PanStream stream = new PanStream();
    private readonly TouchpadGesture gesture;
    private readonly Stopwatch time = Stopwatch.StartNew();
    private readonly System.Windows.Forms.Timer timeout = new System.Windows.Forms.Timer { Interval = 1000 };
    private readonly string statusPath;
    private readonly bool probe;
    private IntPtr activeDevice;
    private double lastGestureFrame;
    private int frames, gestureFrames, horizontal, updates, ended, cancelled;

    public InputWindow(string statusPath, bool probe)
    {
        this.statusPath = statusPath;
        this.probe = probe;
        gesture = new TouchpadGesture(Emit);
        timeout.Tick += delegate
        {
            if (time.Elapsed.TotalMilliseconds - lastGestureFrame < 1800)
                return;
            timeout.Stop();
            gesture.Reset();
            activeDevice = IntPtr.Zero;
        };
        try
        {
            CreateHandle(new CreateParams { Caption = "Komorebi three-finger Pan", Parent = new IntPtr(-3) });
            var registration = new[] { new TouchpadPan.Registration {
                Page = TouchpadPan.Digitizer, Usage = TouchpadPan.Touchpad,
                Flags = 0x100 | 0x2000, Window = Handle } };
            if (!TouchpadPan.RegisterRawInputDevices(registration, 1, (uint)Marshal.SizeOf(registration[0])))
                throw new Win32Exception(Marshal.GetLastWin32Error());
            EnumeratePads();
            if (probe) SaveStatus();
            if (probe)
            {
                var finish = new System.Windows.Forms.Timer { Interval = 45000 };
                finish.Tick += delegate { finish.Dispose(); SaveStatus(); Application.ExitThread(); };
                finish.Start();
            }
        }
        catch
        {
            Dispose();
            throw;
        }
    }

    private void EnumeratePads()
    {
        uint count = 0;
        uint stride = (uint)Marshal.SizeOf(typeof(TouchpadPan.RawDevice));
        if (TouchpadPan.GetRawInputDeviceList(null, ref count, stride) == TouchpadPan.Error || count > 1024)
            return;
        var list = new TouchpadPan.RawDevice[count];
        if (TouchpadPan.GetRawInputDeviceList(list, ref count, stride) == TouchpadPan.Error)
            return;
        for (int i = 0; i < list.Length; i++)
            if (list[i].Type == 2)
                AddDevice(list[i].Handle);
    }

    private void AddDevice(IntPtr handle)
    {
        if (!devices.ContainsKey(handle))
            devices[handle] = PrecisionPad.TryOpen(handle);
    }

    protected override void WndProc(ref Message message)
    {
        try
        {
            if (message.Msg == Input)
                ReadInput(message.LParam);
            else if (message.Msg == DeviceChange)
            {
                PrecisionPad old;
                if (devices.TryGetValue(message.LParam, out old) && old != null)
                    old.Dispose();
                devices.Remove(message.LParam);
                if (message.LParam == activeDevice)
                {
                    gesture.Reset();
                    activeDevice = IntPtr.Zero;
                }
                if (message.WParam.ToInt64() == 1)
                    AddDevice(message.LParam);
            }
            else if (message.Msg == Close)
                Application.ExitThread();
        }
        catch (Exception ex)
        {
            gesture.Reset();
            TouchpadPan.WriteDiagnostic(statusPath, "error: " + ex.Message);
            Application.ExitThread();
        }
        base.WndProc(ref message);
    }

    private void ReadInput(IntPtr handle)
    {
        uint capacity = BufferSize;
        uint copied = TouchpadPan.GetRawInputData(handle, TouchpadPan.RawInput, buffer, ref capacity, HeaderSize);
        if (copied == TouchpadPan.Error || copied < HeaderSize + 8 || Marshal.ReadInt32(buffer) != 2)
            return;
        IntPtr device = Marshal.ReadIntPtr(buffer, 8);
        AddDevice(device);
        var pad = devices[device];
        if (pad == null || (activeDevice != IntPtr.Zero && activeDevice != device))
            return;
        int size = Marshal.ReadInt32(buffer, (int)HeaderSize);
        int count = Marshal.ReadInt32(buffer, (int)HeaderSize + 4);
        if (size <= 0 || count <= 0 || (long)size * count > copied - HeaderSize - 8)
            return;
        for (int i = 0; i < count; i++)
        {
            ContactFrame frame;
            if (!pad.Decode(IntPtr.Add(buffer, (int)HeaderSize + 8 + size * i), (uint)size, out frame))
                continue;
            frames++;
            if (frame.Count == TouchpadPan.GestureContacts)
            {
                gestureFrames++;
                activeDevice = device;
                lastGestureFrame = time.Elapsed.TotalMilliseconds;
                if (!timeout.Enabled)
                    timeout.Start();
            }
            else
            {
                timeout.Stop();
                activeDevice = IntPtr.Zero;
            }
            gesture.Update(frame, time.Elapsed.TotalMilliseconds);
        }
    }

    private void Emit(string message)
    {
        if (message == PanStream.Begin) horizontal++;
        else if (message == PanStream.End) ended++;
        else if (message == PanStream.Cancel) cancelled++;
        else updates++;
        if (!probe)
            stream.Write(message);
        if (probe && (message == PanStream.End || message == PanStream.Cancel || message == PanStream.Begin))
            SaveStatus();
    }

    private void SaveStatus()
    {
        int compatible = 0;
        foreach (var pad in devices.Values)
            if (pad != null)
                compatible++;
        TouchpadPan.WriteDiagnostic(statusPath, string.Format(CultureInfo.InvariantCulture,
            "mode={0}\ncompatible_devices={1}\nframes={2}\ngesture_frames={3}\nhorizontal={4}\nmoves={5}\nended={6}\ncancelled={7}\nstream_error={8}\ngesture_contacts={9}\n",
            probe ? "probe" : "live", compatible, frames, gestureFrames, horizontal,
            updates, ended, cancelled, stream.LastError ?? "", TouchpadPan.GestureContacts));
    }

    public void Dispose()
    {
        timeout.Dispose();
        gesture.Reset();
        stream.Dispose();
        foreach (var pad in devices.Values)
            if (pad != null)
                pad.Dispose();
        DestroyHandle();
        Marshal.FreeHGlobal(buffer);
    }
}

internal struct ContactFrame
{
    public int Count;
    public double X, Y;
    public ushort ScanTime;
    public int PressureSamples;
    public double Pressure;
    public ulong FingerIds;
}

internal sealed class PrecisionPad : IDisposable
{
    private const ushort ContactCount = 0x54, ScanTime = 0x56, Id = 0x51, Tip = 0x42, Confidence = 0x47, Pressure = 0x30;
    private const ushort Desktop = 1, X = 0x30, Y = 0x31;
    private readonly IntPtr data;
    private readonly List<Slot> slots;
    private readonly ushort[] activeUsages = new ushort[16];
    private uint scan;
    private int remaining;
    private ContactFrame frame;
    private readonly ushort countLink, scanLink;

    private sealed class Slot
    {
        public ushort Link;
        public byte ReportId;
        public TouchpadPan.ValueCap X, Y, Pressure;
        public double XScale, YScale;
    }

    private PrecisionPad(IntPtr data, List<Slot> slots, ushort countLink, ushort scanLink)
    {
        this.data = data;
        this.slots = slots;
        this.countLink = countLink;
        this.scanLink = scanLink;
    }

    public static PrecisionPad TryOpen(IntPtr device)
    {
        var info = Marshal.AllocHGlobal(32);
        try
        {
            uint size = 32;
            Marshal.WriteInt32(info, 32);
            if (TouchpadPan.GetRawInputDeviceInfo(device, TouchpadPan.DeviceInfo, info, ref size) == TouchpadPan.Error ||
                Marshal.ReadInt16(info, 20) != TouchpadPan.Digitizer || Marshal.ReadInt16(info, 22) != TouchpadPan.Touchpad)
                return null;
        }
        finally { Marshal.FreeHGlobal(info); }
        uint bytes = 0;
        if (TouchpadPan.GetRawInputDeviceInfo(device, TouchpadPan.PreparsedData, IntPtr.Zero, ref bytes) == TouchpadPan.Error ||
            bytes == 0 || bytes > 65536)
            return null;
        IntPtr data = Marshal.AllocHGlobal((int)bytes);
        bool keep = false;
        try
        {
            TouchpadPan.Caps caps;
            if (TouchpadPan.GetRawInputDeviceInfo(device, TouchpadPan.PreparsedData, data, ref bytes) == TouchpadPan.Error ||
                TouchpadPan.HidP_GetCaps(data, out caps) != TouchpadPan.Success ||
                caps.Page != TouchpadPan.Digitizer || caps.Usage != TouchpadPan.Touchpad ||
                caps.InputValues == 0 || caps.InputValues > 512)
                return null;
            ushort n = caps.InputValues;
            var values = new TouchpadPan.ValueCap[n];
            if (TouchpadPan.HidP_GetValueCaps(0, values, ref n, data) != TouchpadPan.Success)
                return null;
            Array.Resize(ref values, n);
            var count = Array.Find(values, cap => cap.Matches(TouchpadPan.Digitizer, ContactCount));
            var time = Array.Find(values, cap => cap.Matches(TouchpadPan.Digitizer, ScanTime));
            if (count.Page == 0 || time.Page == 0)
                return null;
            var slots = new List<Slot>();
            foreach (var id in values)
            {
                if (!id.Matches(TouchpadPan.Digitizer, Id) || slots.Exists(s => s.Link == id.Link && s.ReportId == id.ReportId))
                    continue;
                var x = Array.Find(values, cap => cap.Link == id.Link && cap.ReportId == id.ReportId && cap.Matches(Desktop, X));
                var y = Array.Find(values, cap => cap.Link == id.Link && cap.ReportId == id.ReportId && cap.Matches(Desktop, Y));
                var pressure = Array.Find(values, cap => cap.Link == id.Link && cap.ReportId == id.ReportId &&
                    cap.Matches(TouchpadPan.Digitizer, Pressure));
                if (x.LogicalMax > x.LogicalMin && y.LogicalMax > y.LogicalMin)
                    slots.Add(new Slot { Link = id.Link, ReportId = id.ReportId, X = x, Y = y, Pressure = pressure,
                        XScale = Centimetres(x, 10.5), YScale = Centimetres(y, 7) });
            }
            if (slots.Count == 0)
                return null;
            slots.Sort((a, b) => a.Link.CompareTo(b.Link));
            keep = true;
            return new PrecisionPad(data, slots, count.Link, time.Link);
        }
        finally { if (!keep) Marshal.FreeHGlobal(data); }
    }

    private static double Centimetres(TouchpadPan.ValueCap axis, double fallback)
    {
        int exponent = (int)(axis.UnitExponent & 15);
        if (exponent > 7) exponent -= 16;
        double size = ((double)axis.PhysicalMax - axis.PhysicalMin) * Math.Pow(10, exponent);
        if (axis.Unit == 0x13) size *= 2.54;
        if ((axis.Unit != 0x11 && axis.Unit != 0x13) || size < 1 || size > 40) size = fallback;
        return size / ((double)axis.LogicalMax - axis.LogicalMin);
    }

    private bool Read(IntPtr report, uint length, ushort page, ushort link, ushort usage, out uint value)
    {
        return TouchpadPan.HidP_GetUsageValue(0, page, link, usage, out value, data, report, length) == TouchpadPan.Success;
    }

    public bool Decode(IntPtr report, uint length, out ContactFrame result)
    {
        result = new ContactFrame();
        uint announced, scanTime;
        if (!Read(report, length, TouchpadPan.Digitizer, countLink, ContactCount, out announced) ||
            !Read(report, length, TouchpadPan.Digitizer, scanLink, ScanTime, out scanTime))
            return false;
        if (announced > 15)
        {
            remaining = 0;
            result.Count = 5;
            return true;
        }
        if (announced != 0)
        {
            scan = scanTime;
            remaining = (int)announced;
            frame = new ContactFrame { ScanTime = (ushort)scanTime };
        }
        else if (remaining == 0 || scanTime != scan)
        {
            remaining = 0;
            return true;
        }
        byte reportId = Marshal.ReadByte(report);
        foreach (var slot in slots)
        {
            if (slot.ReportId != reportId)
                continue;
            if (remaining == 0)
                break;
            remaining--;
            uint usageCount = (uint)activeUsages.Length;
            int status = TouchpadPan.HidP_GetUsages(0, TouchpadPan.Digitizer, slot.Link, activeUsages,
                ref usageCount, data, report, length);
            if (status != TouchpadPan.Success ||
                Array.IndexOf(activeUsages, Tip, 0, (int)usageCount) < 0 ||
                Array.IndexOf(activeUsages, Confidence, 0, (int)usageCount) < 0)
                continue;
            uint id, x, y;
            if (!Read(report, length, TouchpadPan.Digitizer, slot.Link, Id, out id) ||
                !Read(report, length, Desktop, slot.Link, X, out x) ||
                !Read(report, length, Desktop, slot.Link, Y, out y) ||
                id >= 64 || (frame.FingerIds & (1UL << (int)id)) != 0)
            {
                remaining = 0;
                result.Count = 5;
                return true;
            }
            frame.FingerIds |= 1UL << (int)id;
            frame.Count++;
            frame.X += (x - (double)slot.X.LogicalMin) * slot.XScale;
            frame.Y += (y - (double)slot.Y.LogicalMin) * slot.YScale;
            uint pressure;
            if (slot.Pressure.LogicalMax > slot.Pressure.LogicalMin &&
                Read(report, length, TouchpadPan.Digitizer, slot.Link, Pressure, out pressure))
            {
                double normalized = (pressure - (double)slot.Pressure.LogicalMin) /
                    (slot.Pressure.LogicalMax - (double)slot.Pressure.LogicalMin);
                frame.Pressure += Math.Max(0, Math.Min(1, normalized));
                frame.PressureSamples++;
            }
        }
        if (remaining != 0)
            return false;
        if (frame.Count != 0)
        {
            frame.X /= frame.Count;
            frame.Y /= frame.Count;
            if (frame.PressureSamples == frame.Count)
                frame.Pressure /= frame.Count;
        }
        result = frame;
        return true;
    }

    public void Dispose() { Marshal.FreeHGlobal(data); }
}

internal sealed class TouchpadGesture
{
    private enum Phase { Waiting, Undecided, Horizontal, Vertical, Ignore }
    private readonly Action<string> emit;
    private Phase phase;
    private ContactFrame start, previous;
    private ushort lastScanTime;
    private double lastWallTime, elapsed, motionStart;

    public TouchpadGesture(Action<string> emit) { this.emit = emit; }

    private bool Tracking { get { return phase == Phase.Horizontal || phase == Phase.Vertical; } }

    public void Update(ContactFrame sample, double milliseconds)
    {
        if (sample.Count != TouchpadPan.GestureContacts)
        {
            if (Tracking)
                emit(sample.Count < TouchpadPan.GestureContacts ? PanStream.End : PanStream.Cancel);
            // Once a gesture ends, ignore its remaining fingers until they lift.
            if (phase != Phase.Waiting || sample.Count > TouchpadPan.GestureContacts)
                phase = sample.Count == 0 ? Phase.Waiting : Phase.Ignore;
            return;
        }
        if (phase == Phase.Ignore)
            return;
        if (phase == Phase.Waiting)
        {
            start = previous = sample;
            lastScanTime = sample.ScanTime;
            lastWallTime = milliseconds;
            elapsed = 0;
            motionStart = 0;
            phase = Phase.Undecided;
            return;
        }
        if (sample.FingerIds != start.FingerIds)
        {
            if (Tracking) emit(PanStream.Cancel);
            phase = Phase.Ignore;
            return;
        }
        // Scan Time advances in tenths of a millisecond and wraps at 16 bits.
        double previousTime = elapsed;
        int ticks = unchecked((ushort)(sample.ScanTime - lastScanTime));
        elapsed += ticks > 0 && ticks <= 2500 ? ticks / 10.0 : Math.Max(0, milliseconds - lastWallTime);
        lastScanTime = sample.ScanTime;
        lastWallTime = milliseconds;
        if (phase == Phase.Undecided)
        {
            double x = Math.Abs(sample.X - start.X), y = Math.Abs(sample.Y - start.Y);
            if (x < 0.02 && y < 0.02)
                motionStart = elapsed;
            if (y >= 0.20 && y > x * 1.35 &&
                (sample.Y - previous.Y) * (sample.Y - start.Y) > 0)
            {
                // Only the last sample interval drives the first vertical frame.
                // Match its time base so a short flick keeps its release velocity.
                phase = Phase.Vertical;
                motionStart = previousTime;
                if ((previous.Y - start.Y) * (sample.Y - start.Y) < 0)
                    previous.Y = start.Y;
            }
            else if (x >= 0.20 && x > y * 1.35)
                phase = Phase.Horizontal;
            else
            {
                // Horizontal Pan still uses the original touch-down position.
                previous.Y = sample.Y;
                return;
            }
            emit(PanStream.Begin);
            emit(PanStream.Move(0, 0, motionStart, null));
        }
        double dx = phase == Phase.Horizontal ? sample.X - previous.X : 0;
        double dy = phase == Phase.Vertical ? sample.Y - previous.Y : 0;
        if (dx != 0 || dy != 0)
        {
            double? pressure = sample.PressureSamples == sample.Count ? (double?)sample.Pressure : null;
            emit(PanStream.Move(dx, dy, elapsed, pressure));
        }
        previous = sample;
    }

    public void Reset()
    {
        if (Tracking) emit(PanStream.Cancel);
        phase = Phase.Waiting;
    }
}

internal sealed class PanStream : IDisposable
{
    internal const string Begin = "{\"type\":\"PanGesture\",\"content\":\"Begin\"}";
    internal const string End = "{\"type\":\"PanGesture\",\"content\":\"End\"}";
    internal const string Cancel = "{\"type\":\"PanGesture\",\"content\":\"Cancel\"}";
    private NetworkStream stream;
    public string LastError { get; private set; }

    internal static string Move(double dx, double dy, double t, double? pressure)
    {
        string values = string.Format(CultureInfo.InvariantCulture,
            "\"dx\":{0:F5},\"dy\":{1:F5},\"t\":{2:F3}", dx, dy, t);
        if (pressure.HasValue)
            values += ",\"pressure\":" + pressure.Value.ToString("F4", CultureInfo.InvariantCulture);
        return "{\"type\":\"PanGesture\",\"content\":{\"Move\":{" + values + "}}}";
    }

    private sealed class LocalSocket : EndPoint
    {
        private readonly byte[] path;

        public LocalSocket(string value)
        {
            path = Encoding.UTF8.GetBytes(value);
            if (path.Length > 107)
                throw new PathTooLongException("The Komorebi socket path is too long.");
        }

        public override AddressFamily AddressFamily { get { return AddressFamily.Unix; } }

        public override SocketAddress Serialize()
        {
            var address = new SocketAddress(AddressFamily.Unix, 110);
            for (int i = 0; i < path.Length; i++)
                address[2 + i] = path[i];
            return address;
        }

        public override EndPoint Create(SocketAddress address) { return this; }
    }

    private static NetworkStream Open(out Socket socket)
    {
        var path = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "komorebi", "komorebi.sock");
        socket = new Socket(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified);
        try
        {
            socket.Connect(new LocalSocket(path));
            return new NetworkStream(socket, true) { WriteTimeout = 100, ReadTimeout = 1500 };
        }
        catch
        {
            socket.Dispose();
            throw;
        }
    }

    internal static int TestConnection()
    {
        try
        {
            Socket socket;
            using (var test = Open(out socket))
            {
                byte[] request = Encoding.UTF8.GetBytes("{\"type\":\"State\"}\n");
                test.Write(request, 0, request.Length);
                // A State reply is framed by EOF. Closing on its first byte
                // resets the peer while it is still writing the snapshot.
                socket.Shutdown(SocketShutdown.Send);
                var buffer = new byte[8192];
                int count;
                bool started = false;
                byte last = 0;
                while ((count = test.Read(buffer, 0, buffer.Length)) > 0)
                {
                    if (!started && buffer[0] != '{') return 2;
                    started = true;
                    last = buffer[count - 1];
                }
                return started && last == '}' ? 0 : 2;
            }
        }
        catch { return 1; }
    }

    public void Write(string message)
    {
        try
        {
            if (message == Begin)
            {
                Dispose();
                Socket socket;
                stream = Open(out socket);
                LastError = null;
            }
            if (stream == null)
                return;
            byte[] packet = Encoding.UTF8.GetBytes(message + "\n");
            stream.Write(packet, 0, packet.Length);
            if (message == End || message == Cancel)
                Dispose();
        }
        catch (Exception ex)
        {
            LastError = ex.Message;
            Dispose();
        }
    }

    public void Dispose()
    {
        if (stream != null)
            stream.Dispose();
        stream = null;
    }
}

internal static class SystemTest
{
    private static ContactFrame Frame(int count, double x, double y, ulong ids)
    {
        return new ContactFrame { Count = count, X = x, Y = y, FingerIds = ids };
    }

    private static bool VerticalStart(double sign)
    {
        var output = new List<string>();
        var g = new TouchpadGesture(output.Add);
        g.Update(Frame(3, 0, 0, 7), 0);
        g.Update(Frame(3, 0, sign * 0.10, 7), 20);
        g.Update(Frame(3, 0, sign * 0.19, 7), 38);
        if (output.Count != 0) return false;
        g.Update(Frame(3, 0, sign * 0.21, 7), 42);
        g.Update(Frame(3, 0, sign * 0.23, 7), 46);
        g.Update(Frame(3, 0, sign * 0.21, 7), 50);
        g.Update(Frame(0, 0, 0, 0), 55);
        return output.Count == 6 && output[0] == PanStream.Begin &&
            output[1] == PanStream.Move(0, 0, 38, null) &&
            output[2] == PanStream.Move(0, sign * 0.02, 42, null) &&
            output[3] == PanStream.Move(0, sign * 0.02, 46, null) &&
            output[4] == PanStream.Move(0, -sign * 0.02, 50, null) && output[5] == PanStream.End;
    }


    public static int Run()
    {
        var output = new List<string>();
        var g = new TouchpadGesture(output.Add);
        g.Update(Frame(2, 0, 0, 3), 0);
        g.Update(Frame(3, 1, 1, 7), 10);
        g.Update(Frame(3, 1.29, 1, 7), 20);
        g.Update(Frame(3, 1.41, 1.01, 7), 30);
        g.Update(Frame(2, 1.41, 1, 3), 40);
        g.Update(Frame(3, 2, 1, 7), 45);
        g.Update(Frame(0, 0, 0, 0), 50);
        bool horizontal = output.Count == 5 && output[0] == PanStream.Begin &&
            output[1] == PanStream.Move(0, 0, 0, null) &&
            output[2].Contains("\"dx\":0.29000") && output[3].Contains("\"dx\":0.12000") && output[4] == PanStream.End;
        output.Clear();
        g.Update(Frame(3, 1, 1, 7), 60);
        var pressed = Frame(3, 1.01, 2, 7);
        pressed.Pressure = 0.75;
        pressed.PressureSamples = 3;
        pressed.ScanTime = 80;
        g.Update(pressed, 70);
        g.Update(Frame(3, 2, 2, 7), 80);
        g.Update(Frame(3, 2, 1.6, 7), 85);
        g.Update(Frame(0, 0, 0, 0), 90);
        bool vertical = output.Count == 5 && output[0] == PanStream.Begin &&
            output[2] == PanStream.Move(0, 1, 8, 0.75) &&
            output[3].Contains("\"dy\":-0.40000") && output[4] == PanStream.End;
        output.Clear();
        g.Update(Frame(3, 1, 1, 7), 100);
        g.Update(Frame(3, 0.7, 1, 7), 110);
        g.Update(Frame(3, 0.6, 1, 11), 120);
        bool cancelled = output.Count == 4 && output[2].Contains("\"dx\":-0.30000") && output[3] == PanStream.Cancel;
        output.Clear();
        g.Reset();
        g.Update(Frame(4, 1, 1, 15), 130);
        g.Update(Frame(4, 2, 1, 15), 140);
        g.Update(Frame(3, 2, 2, 7), 150);
        g.Update(Frame(3, 2, 3, 7), 160);
        g.Update(Frame(0, 0, 0, 0), 170);
        bool fourFingerIgnored = output.Count == 0;
        g.Update(Frame(3, 1, 1, 7), 180);
        g.Update(Frame(3, 1.3, 1, 7), 190);
        g.Update(Frame(4, 1.4, 1, 15), 200);
        g.Update(Frame(3, 2, 1, 7), 210);
        g.Update(Frame(0, 0, 0, 0), 220);
        bool extraFingerCancels = output.Count == 4 && output[3] == PanStream.Cancel;
        return VerticalStart(-1) && VerticalStart(1) && horizontal && vertical && cancelled && fourFingerIgnored && extraFingerCancels ? 0 : 1;
    }
}
