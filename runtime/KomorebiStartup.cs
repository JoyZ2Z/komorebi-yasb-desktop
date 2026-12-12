using System;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text.RegularExpressions;
using System.Threading;
using Microsoft.Win32.SafeHandles;

internal static class KomorebiStartup
{
#if LEGACY_LAYOUT
    private const string StartCommand = "Start -AtLogon -ManagedStartup";
    private const string Lifecycle = @"Local\KomorebiInteractiveWorkspacePanTrial";
    private const string EventPrefix = @"Local\KomorebiInteractiveWorkspacePan";
#else
    private const string StartCommand = "Start -ManagedStartup";
    private const string Lifecycle = @"Local\PortableKomorebiDesktopLifecycle";
    private const string EventPrefix = @"Local\PortableKomorebiDesktop";
#endif
    private static readonly string Runtime = Path.GetDirectoryName(AppDomain.CurrentDomain.BaseDirectory.TrimEnd('\\'));

    [DllImport("user32.dll")]
    private static extern IntPtr GetShellWindow();

    [DllImport("user32.dll")]
    private static extern uint GetWindowThreadProcessId(IntPtr window, out int pid);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr FindWindow(string className, string title);

    [DllImport("user32.dll")]
    private static extern bool IsWindowVisible(IntPtr hwnd);

    [DllImport("kernel32.dll")]
    private static extern ulong GetTickCount64();

    private static readonly string Home = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
    private static readonly string Bin = Path.Combine(Runtime, "bin");
#if LEGACY_LAYOUT
    private static readonly string Keys = Path.Combine(Runtime, "whkdrc");
    private static readonly string Profile = Path.Combine(Home, @".config\komorebi-nightly\72aa4c97");
    private static readonly string Tools = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), @"Programs\komorebi-nightly\72aa4c97");
    private static readonly string Whkd = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), @"whkd\bin\whkd.exe");
#else
    private static readonly string Profile = Path.GetFullPath(Path.Combine(Runtime, "..", "profiles", "komorebi"));
    private static readonly string Tools = Bin;
    private static readonly string Whkd = Path.Combine(Bin, "whkd.exe");
    private static readonly string Keys = Path.Combine(Profile, "whkdrc");
#endif
    private static readonly int Session = Process.GetCurrentProcess().SessionId;

    private static bool Running(string name)
    {
        bool found = false;
        foreach (var p in Process.GetProcessesByName(name))
            using (p) { if (p.SessionId == Session) found = true; }
        return found;
    }

    private static void Shortcut(string name, bool delayed)
    {
        try
        {
            string path = Path.Combine(Runtime, delayed ? "delayed" : "", name + ".lnk");
            if (!File.Exists(path) || Running(name)) return;
            // Respect the original Run entry if the user or the app re-enables it.
            if (delayed && Microsoft.Win32.Registry.GetValue(
                @"HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Run", name, null) != null) return;
            using (Process.Start(new ProcessStartInfo(path) {
                UseShellExecute = true, WindowStyle = ProcessWindowStyle.Hidden, ErrorDialog = false
            })) { }
            Log("Launch requested: " + name);
        }
        catch (Exception error) { Log("Optional " + name + ": " + error.Message); }
    }

    // Share the supervisor wait. Only the first few seconds of a new launch
    // may retry thide; a later manual tray exit must stay effective.
    private sealed class StartupChecks
    {
        private readonly Stopwatch clock = Stopwatch.StartNew();
        private long displayAt;
        private long trayAt = -1;
        private int attempts;

        internal StartupChecks()
        {
            try
            {
                int pid;
                GetWindowThreadProcessId(GetShellWindow(), out pid);
                using (var shell = Process.GetProcessById(pid))
                    displayAt = 75000 - Math.Max(0L, (long)(DateTime.UtcNow - shell.StartTime.ToUniversalTime()).TotalMilliseconds);
            }
            catch (Exception e) { Log("Shell clock: " + e.Message); displayAt = 75000; }
            if (displayAt <= 0 || !File.Exists(Path.Combine(Runtime, "delayed", "DisplayMagician.lnk")))
                displayAt = -1;
            if (File.Exists(Path.Combine(Runtime, "thide.lnk")) && !Running("thide"))
                CheckTray();
        }

        private void CheckTray()
        {
            IntPtr tray = FindWindow("Shell_TrayWnd", null);
            bool running = Running("thide");
            trayAt = -1;
            if (running && tray != IntPtr.Zero && !IsWindowVisible(tray))
            {
                Log("thide ready: taskbar hidden");
                return;
            }
            if (attempts >= 3)
            {
                Log("Optional thide not ready: running=" + running + ", taskbar=" + tray);
                return;
            }
            if (tray != IntPtr.Zero && !running) Shortcut("thide", false);
            attempts++;
            trayAt = clock.ElapsedMilliseconds + attempts * 1500;
        }

        internal int TimeoutMs()
        {
            long due = trayAt < 0 ? displayAt : displayAt < 0 ? trayAt : Math.Min(trayAt, displayAt);
            return due < 0 ? Timeout.Infinite : (int)Math.Max(0L, due - clock.ElapsedMilliseconds);
        }

        internal void RunDue()
        {
            if (trayAt >= 0 && clock.ElapsedMilliseconds >= trayAt) CheckTray();
            if (displayAt >= 0 && clock.ElapsedMilliseconds >= displayAt)
            {
                displayAt = -1;
                Shortcut("DisplayMagician", true);
            }
        }
    }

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
        using (var restore = new EventWaitHandle(false, EventResetMode.ManualReset, EventPrefix + "Stop"))
        using (var halt = new EventWaitHandle(false, EventResetMode.ManualReset, EventPrefix + "Halt"))
        using (var reload = new EventWaitHandle(false, EventResetMode.AutoReset, EventPrefix + "ReloadHotkeys"))
        {
            Log("Waiting for Explorer");
            var stopSignals = new WaitHandle[] { restore, halt };
            var wait = Stopwatch.StartNew();
            int reason = WaitHandle.WaitTimeout;
            while (GetShellWindow() == IntPtr.Zero && wait.ElapsedMilliseconds < 20000)
            {
                reason = WaitHandle.WaitAny(stopSignals, 150);
                if (reason != WaitHandle.WaitTimeout) return CompleteStop(reason);
            }
            if (GetShellWindow() == IntPtr.Zero) throw new InvalidOperationException("Explorer did not become ready");
            Log("Explorer ready");
            var delayed = new StartupChecks();
            reason = WaitHandle.WaitAny(stopSignals, 0);
            if (reason != WaitHandle.WaitTimeout) return CompleteStop(reason);

            bool started = false;
            try
            {
                string[] ids;
                try { ids = StartDesktop(); }
                catch (InvalidOperationException error)
                {
                    Log("First launch attempt failed: " + error.Message);
                    reason = WaitHandle.WaitAny(stopSignals, 250);
                    if (reason != WaitHandle.WaitTimeout) return CompleteStop(reason);
                    ids = RunScript(StartCommand).Split(',');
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
                            using (var keysExit = new ProcessExit(keys))
                                reason = WaitHandle.WaitAny(new WaitHandle[] { restore, halt, daemonExit, bridgeExit, reload, keysExit }, delayed.TimeoutMs());
                            if (reason == WaitHandle.WaitTimeout) { delayed.RunDue(); continue; }
                            if (reason < 2) break;
                            if (reason < 4) throw new InvalidOperationException(reason == 2 ? "Komorebi exited" : "Touchpad bridge exited");
                            if (reason == 5 && recoveredHotkeys && lastRecovery.ElapsedMilliseconds < 10000)
                                throw new InvalidOperationException("WHKD exited again");
                            var replacement = OpenProcess(RunScript("ReloadHotkeys -ManagedStartup"), "whkd");
                            keys.Dispose();
                            keys = replacement;
                            Log("WHKD " + (reason == 4 ? "reloaded: " : "recovered: ") + keys.Id);
                            recoveredHotkeys = reason == 5;
                            if (recoveredHotkeys) lastRecovery.Restart();
                        }
                    }
                    finally { keys.Dispose(); }
                }
                started = false;
                return CompleteStop(reason);
            }
            finally
            {
                if (started) RunScript("Stop -ManagedCleanup");
            }
        }
    }

#if LEGACY_LAYOUT
    private static string Digest(string path)
    {
        using (var hash = SHA256.Create())
        using (var input = File.OpenRead(path)) return Convert.ToBase64String(hash.ComputeHash(input));
    }

    private static string HotkeyStamp()
    {
        return Runtime + "|" + Digest(Path.Combine(Profile, "whkdrc")) + "|" +
            Digest(Path.Combine(Runtime, "WorkspacePanTrial.ps1")) + "|" + Digest(Path.Combine(Runtime, "whkdrc"));
    }

    private static void PrepareHotkeys()
    {
        string stamp = Path.Combine(Runtime, "logs", "hotkeys.sha256");
        if (File.Exists(stamp) && File.Exists(Path.Combine(Runtime, "whkdrc")) &&
            File.ReadAllText(stamp) == HotkeyStamp()) return;
        Log("Regenerating hotkeys");
        RunScript("Validate -ManagedStartup");
        File.WriteAllText(stamp, HotkeyStamp());
    }

#endif
    private static Process Launch(string path, string arguments, bool capture, string readyToken = null)
    {
        var info = new ProcessStartInfo(path, arguments) {
            WorkingDirectory = Home, UseShellExecute = false, CreateNoWindow = true,
            RedirectStandardOutput = capture, RedirectStandardError = capture
        };
        info.EnvironmentVariables["KOMOREBI_CONFIG_HOME"] = Profile;
        info.EnvironmentVariables["WHKD_CONFIG_HOME"] = Profile;
        info.EnvironmentVariables["KOMOREBI_TRIAL_LOG_DIR"] = Path.Combine(Runtime, "logs");
        info.EnvironmentVariables["RUST_LOG"] = "warn";
        info.EnvironmentVariables["PATH"] = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),
            @"PowerShell\7") + ";" + Tools + ";" + info.EnvironmentVariables["PATH"];
        if (readyToken != null) info.EnvironmentVariables["KOMOREBI_STARTUP_TOKEN"] = readyToken;
        return Process.Start(info);
    }

    private static string Probe(string path, string args, int timeout)
    {
        using (var child = Launch(path, args, true))
        {
            var output = child.StandardOutput.ReadToEndAsync();
            var error = child.StandardError.ReadToEndAsync();
            if (!child.WaitForExit(timeout)) {
                child.Kill();
                throw new InvalidOperationException(args + " timed out");
            }
            if (child.ExitCode != 0) throw new InvalidOperationException(args + ": " + error.Result.Trim());
            return output.Result;
        }
    }

    private static string StateOption()
    {
        // A same-boot restart should retain the layout. HWNDs from before
        // boot are meaningless even if the OS has recycled their values.
        string state = Path.Combine(Path.GetTempPath(), "komorebi.state.json");
        if (File.Exists(state) && File.GetLastWriteTimeUtc(state) <
            DateTime.UtcNow.AddMilliseconds(-(double)GetTickCount64()))
        {
            Log("Ignoring pre-boot window handles");
            return " --clean-state";
        }
        return "";
    }

    private static void WaitForDaemon(Process daemon, EventWaitHandle ready, string cli)
    {
        using (var exited = new ProcessExit(daemon))
        {
            int which = WaitHandle.WaitAny(new WaitHandle[] { exited, ready }, 15000);
            if (which == 0) throw new InvalidOperationException("Daemon exited before ready");
            if (which == WaitHandle.WaitTimeout) Log("Readiness event timed out, checking the command socket");
        }
        // The event prevents probing a socket that has only been bound. Still
        // require one valid reply, including when recovering an older binary.
        string state = Probe(cli, "state", 3000);
        if (!Regex.IsMatch(state, "\"monitors\"\\s*:\\s*\\{[^{}]*?\"elements\"\\s*:\\s*\\[\\s*\\{"))
            throw new InvalidOperationException("No active monitor reported");
    }

    private static string[] StartDesktop()
    {
        // Only a clean launch is eligible. Keep the original reconciliation path
        // for an already running or partially restored desktop.
        bool cleanup = false;
        using (var lifecycle = new Mutex(false, Lifecycle))
        {
            try { if (!lifecycle.WaitOne(0)) throw new InvalidOperationException("Desktop operation in progress"); }
            catch (AbandonedMutexException) { }
            try
            {
                if (!Running("komorebi") && !Running("whkd") && !Running("KomorebiTouchpadPan"))
                {
                    try { return StartClean(); }
                    catch (Exception e) { cleanup = true; Log("Native startup failed: " + e.Message); }
                }
            }
            finally { lifecycle.ReleaseMutex(); }
        }
        // Recovery takes the same lifecycle mutex. Never wait for it while holding the mutex.
        if (cleanup) RunScript("Stop -ManagedCleanup");
        Log("Using PowerShell recovery");
        return RunScript(StartCommand).Split(',');
    }

    private static string[] StartClean()
    {
        string cli = Path.Combine(Tools, "komorebic.exe");
        string config = Path.Combine(Profile, "komorebi.json");
        string bridge = Path.Combine(Bin, "KomorebiTouchpadPan.exe");
        string wm = Path.Combine(Bin, "komorebi.exe");
        foreach (var file in new [] { cli, wm, Whkd, config, bridge, Path.Combine(Runtime, "FocusScrollingColumn.ps1"),
            Path.Combine(Tools, "komorebic-no-console.exe"), Path.Combine(Profile, "save-komorebi-window-modes.ps1"),
            Path.Combine(Bin, "komorebi-window-action.exe"), Path.Combine(Bin, "komorebi-empty-workspace.exe"), Path.Combine(Bin, "komorebi-remember-float.exe") })
            if (!File.Exists(file)) throw new FileNotFoundException(file);
#if LEGACY_LAYOUT
        PrepareHotkeys();
#endif
        if (!File.Exists(Keys)) throw new FileNotFoundException(Keys);
        Log("Native launch");
        string token = Guid.NewGuid().ToString("N");
        using (var ready = new EventWaitHandle(false, EventResetMode.ManualReset, @"Local\KomorebiReady-" + token))
        using (var daemon = Launch(wm, "--config=\"" + config + "\" --workspace-animation" + StateOption(), false, token))
        {
            WaitForDaemon(daemon, ready, cli);
            Log("Daemon ready");
            Probe(cli, "animation-duration 175", 4000);
            Probe(cli, "animation-duration 140 --animation-type movement", 4000);
            Probe(cli, "animation-duration 140 --animation-type transparency", 4000);
            using (var keys = Launch(Whkd, "--config=\"" + Keys + "\"", false))
            using (var pan = Launch(bridge, "", false))
            {
                if (pan.WaitForExit(300) || keys.HasExited) throw new InvalidOperationException("Desktop component exited");
                Probe(bridge, "--self-test-link", 4000);
                if (daemon.HasExited || keys.HasExited || pan.HasExited) throw new InvalidOperationException("Desktop not stable");
                string detail = string.Format("Trial daemon {0}, whkd {1}, bridge {2}", daemon.Id, keys.Id, pan.Id);
                File.WriteAllText(Path.Combine(Runtime, "trial-status.json"),
                    "{\"phase\":\"running\",\"detail\":\"" + detail + "\",\"updated\":\"" + DateTimeOffset.UtcNow.ToString("o") + "\"}");
                return new [] { daemon.Id.ToString(), keys.Id.ToString(), pan.Id.ToString() };
            }
        }
    }

    private static int CompleteStop(int reason)
    {
#if LEGACY_LAYOUT
        RunScript(reason == 0 ? "Restore -ManagedCleanup" : "Stop -ManagedCleanup");
#else
        RunScript("Stop -ManagedCleanup");
#endif
        Log(reason == 0 ? "Restored previous version" : "Stopped");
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
                // The recovery script may wait on the mutex, daemon and four probes,
                // then unwind its own children. Keep the outer deadline strictly later.
                if (!process.WaitForExit(mode.StartsWith("Start ") ? 90000 : 60000))
                {
                    process.Kill();
                    throw new TimeoutException("PowerShell operation timed out: " + mode);
                }
                if (process.ExitCode != 0)
                    throw new InvalidOperationException(mode + " returned " + process.ExitCode + ". See trial-status.json and logs/startup.stderr.txt");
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
#if LEGACY_LAYOUT
        string directory = Path.Combine(Runtime, "logs");
#else
        string directory = Path.GetFullPath(Path.Combine(Runtime, "..", "logs"));
#endif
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
