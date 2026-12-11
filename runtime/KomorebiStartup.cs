using System;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Threading;
using Microsoft.Win32.SafeHandles;

internal static class KomorebiStartup
{
    private const string EventPrefix = @"Local\PortableKomorebiDesktop";
    private static readonly string Runtime = Path.GetDirectoryName(AppDomain.CurrentDomain.BaseDirectory.TrimEnd('\\'));

    [DllImport("user32.dll")]
    private static extern IntPtr GetShellWindow();

    private static int Main()
    {
        try
        {
            bool created;
            using (var instance = new Mutex(false, EventPrefix + "TaskHost", out created))
            {
                if (!created) return 0;
                return Run();
            }
        }
        catch (Exception error)
        {
            try { Log(error.Message); } catch (IOException) { }
            return 1;
        }
    }

    private static int Run()
    {
        using (var halt = new EventWaitHandle(false, EventResetMode.ManualReset, EventPrefix + "Halt"))
        using (var reload = new EventWaitHandle(false, EventResetMode.AutoReset, EventPrefix + "ReloadHotkeys"))
        {
            Log("Waiting for Explorer");
            var wait = Stopwatch.StartNew();
            while (GetShellWindow() == IntPtr.Zero && wait.ElapsedMilliseconds < 20000)
            {
                if (halt.WaitOne(150)) return CompleteStop();
            }
            if (GetShellWindow() == IntPtr.Zero) throw new InvalidOperationException("Explorer did not become ready");
            if (halt.WaitOne(0)) return CompleteStop();

            bool started = false;
            try
            {
                string[] ids;
                try { ids = RunScript("Start -ManagedStartup").Split(','); }
                catch (InvalidOperationException error)
                {
                    Log("First launch attempt failed: " + error.Message);
                    if (halt.WaitOne(250)) return CompleteStop();
                    ids = RunScript("Start -ManagedStartup").Split(',');
                }
                started = true;
                if (ids.Length != 3) throw new InvalidOperationException("Unexpected startup response");
                using (var daemon = OpenProcess(ids[0], "komorebi"))
                using (var bridge = OpenProcess(ids[2], "KomorebiTouchpadPan"))
                using (var daemonExit = new ProcessExit(daemon))
                using (var bridgeExit = new ProcessExit(bridge))
                {
                    var keys = OpenProcess(ids[1], "whkd");
                    try
                    {
                        Log("Ready: " + string.Join(",", ids));
                        var lastRecovery = Stopwatch.StartNew();
                        bool recoveredHotkeys = false;
                        for (;;)
                        {
                            int reason;
                            using (var keysExit = new ProcessExit(keys))
                                reason = WaitHandle.WaitAny(new WaitHandle[] { halt, daemonExit, bridgeExit, reload, keysExit });
                            if (reason == 0) break;
                            if (reason < 3) throw new InvalidOperationException(reason == 1 ? "Komorebi exited" : "Touchpad bridge exited");
                            if (reason == 4 && recoveredHotkeys && lastRecovery.ElapsedMilliseconds < 10000)
                                throw new InvalidOperationException("WHKD exited again");
                            var replacement = OpenProcess(RunScript("ReloadHotkeys -ManagedStartup"), "whkd");
                            keys.Dispose();
                            keys = replacement;
                            Log("WHKD " + (reason == 3 ? "reloaded: " : "recovered: ") + keys.Id);
                            recoveredHotkeys = reason == 4;
                            if (recoveredHotkeys) lastRecovery.Restart();
                        }
                    }
                    finally { keys.Dispose(); }
                }
                started = false;
                return CompleteStop();
            }
            finally
            {
                if (started) RunScript("Stop -ManagedCleanup");
            }
        }
    }

    private static int CompleteStop()
    {
        RunScript("Stop -ManagedCleanup");
        Log("Stopped");
        return 0;
    }

    private static string RunScript(string mode)
    {
        string result = Path.Combine(Path.GetTempPath(), "komorebi-task-" + Guid.NewGuid().ToString("N") + ".txt");
        var info = new ProcessStartInfo
        {
            FileName = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), @"PowerShell\7\pwsh.exe"),
            Arguments = "-NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"" +
                Path.Combine(Runtime, "WorkspacePanTrial.ps1") + "\" -Mode " + mode + " -ManagedResult \"" + result + "\"",
            WorkingDirectory = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
            UseShellExecute = false,
            CreateNoWindow = true
        };
        try
        {
            using (var process = Process.Start(info))
            {
                if (!process.WaitForExit(40000))
                {
                    process.Kill();
                    throw new TimeoutException("PowerShell operation timed out: " + mode);
                }
                if (process.ExitCode != 0)
                    throw new InvalidOperationException(mode + " returned " + process.ExitCode + ". See logs/komorebi-startup-errors.txt");
                return File.Exists(result) ? File.ReadAllText(result).Trim() : "";
            }
        }
        finally { File.Delete(result); }
    }

    private static Process OpenProcess(string id, string name)
    {
        var process = Process.GetProcessById(int.Parse(id));
        using (var current = Process.GetCurrentProcess())
        {
            if (process.SessionId == current.SessionId && process.ProcessName == name) return process;
        }
        process.Dispose();
        throw new InvalidOperationException("Expected process was not started: " + name);
    }

    private static void Log(string message)
    {
        string directory = Path.Combine(Path.GetDirectoryName(Runtime), "logs");
        Directory.CreateDirectory(directory);
        File.AppendAllText(Path.Combine(directory, "task-launcher.log"), DateTimeOffset.Now.ToString("o") + " " + message + Environment.NewLine);
    }

    private sealed class ProcessExit : WaitHandle
    {
        internal ProcessExit(Process process)
        {
            SafeWaitHandle = new SafeWaitHandle(process.Handle, false);
        }
    }
}
