// Measurements the Windows end-to-end exam takes from a helper process (packaging/e2e/student.ps1). Everything here
// only observes the machine or injects ordinary input as the same standard user; nothing here touches the app.
using System;
using System.Collections.Generic;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

public static class FpProbe
{
    const uint GENERIC_ALL = 0x10000000;
    const uint DESKTOP_READOBJECTS = 0x0001, DESKTOP_ENUMERATE = 0x0040;
    const int UOI_NAME = 2;
    const uint INPUT_KEYBOARD = 1, KEYEVENTF_EXTENDEDKEY = 1, KEYEVENTF_KEYUP = 2;
    const uint CF_UNICODETEXT = 13, GMEM_MOVEABLE = 2;
    const uint SYNCHRONIZE = 0x00100000;

    [StructLayout(LayoutKind.Sequential)] struct MOUSEINPUT { public int dx, dy; public uint mouseData, dwFlags, time; public IntPtr dwExtraInfo; }
    [StructLayout(LayoutKind.Sequential)] struct KEYBDINPUT { public ushort wVk, wScan; public uint dwFlags, time; public IntPtr dwExtraInfo; }
    [StructLayout(LayoutKind.Explicit)] struct InputUnion { [FieldOffset(0)] public MOUSEINPUT mi; [FieldOffset(0)] public KEYBDINPUT ki; }
    [StructLayout(LayoutKind.Sequential)] struct INPUT { public uint type; public InputUnion u; }
    delegate bool EnumProc(IntPtr hwnd, IntPtr lparam);

    [DllImport("user32.dll", SetLastError = true)] static extern IntPtr OpenInputDesktop(uint flags, bool inherit, uint access);
    [DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern IntPtr OpenDesktop(string name, uint flags, bool inherit, uint access);
    [DllImport("user32.dll", SetLastError = true)] static extern bool CloseDesktop(IntPtr desktop);
    [DllImport("user32.dll", SetLastError = true)] static extern bool SetThreadDesktop(IntPtr desktop);
    [DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern bool GetUserObjectInformation(IntPtr obj, int index, StringBuilder info, int length, out int needed);
    [DllImport("user32.dll", SetLastError = true)] static extern bool EnumDesktopWindows(IntPtr desktop, EnumProc proc, IntPtr lparam);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr hwnd, StringBuilder text, int count);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr hwnd, StringBuilder text, int count);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr hwnd, uint message, IntPtr wparam, IntPtr lparam);
    [DllImport("user32.dll", SetLastError = true)] static extern uint SendInput(uint count, INPUT[] inputs, int size);
    [DllImport("user32.dll")] static extern short GetAsyncKeyState(int key);
    [DllImport("user32.dll")] static extern uint MapVirtualKey(uint code, uint type);
    [DllImport("user32.dll")] static extern IntPtr GetDC(IntPtr hwnd);
    [DllImport("user32.dll")] static extern int ReleaseDC(IntPtr hwnd, IntPtr dc);
    [DllImport("user32.dll")] static extern int GetSystemMetrics(int index);
    [DllImport("user32.dll", SetLastError = true)] static extern bool OpenClipboard(IntPtr owner);
    [DllImport("user32.dll", SetLastError = true)] static extern bool CloseClipboard();
    [DllImport("user32.dll", SetLastError = true)] static extern bool EmptyClipboard();
    [DllImport("user32.dll", SetLastError = true)] static extern IntPtr SetClipboardData(uint format, IntPtr data);
    [DllImport("user32.dll")] static extern int CountClipboardFormats();
    [DllImport("user32.dll")] static extern uint GetClipboardSequenceNumber();
    [DllImport("kernel32.dll", SetLastError = true)] static extern IntPtr GlobalAlloc(uint flags, UIntPtr bytes);
    [DllImport("kernel32.dll", SetLastError = true)] static extern IntPtr GlobalLock(IntPtr memory);
    [DllImport("kernel32.dll", SetLastError = true)] static extern bool GlobalUnlock(IntPtr memory);
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern IntPtr OpenEvent(uint access, bool inherit, string name);
    [DllImport("kernel32.dll", SetLastError = true)] static extern uint WaitForSingleObject(IntPtr handle, uint milliseconds);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);
    [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr parent, EnumProc proc, IntPtr lparam);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr hwnd, out RECT rect);
    [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr hwnd, IntPtr dc, uint flags);
    [StructLayout(LayoutKind.Sequential)] struct RECT { public int left, top, right, bottom; }
    [DllImport("gdi32.dll")] static extern IntPtr CreateCompatibleDC(IntPtr dc);
    [DllImport("gdi32.dll")] static extern IntPtr CreateCompatibleBitmap(IntPtr dc, int width, int height);
    [DllImport("gdi32.dll")] static extern IntPtr SelectObject(IntPtr dc, IntPtr obj);
    [DllImport("gdi32.dll")] static extern bool BitBlt(IntPtr dest, int x, int y, int w, int h, IntPtr src, int sx, int sy, uint rop);
    [DllImport("gdi32.dll")] static extern int GetDIBits(IntPtr dc, IntPtr bitmap, uint start, uint lines, byte[] bits, byte[] info, uint usage);
    [DllImport("gdi32.dll")] static extern bool DeleteObject(IntPtr obj);
    [DllImport("gdi32.dll")] static extern bool DeleteDC(IntPtr dc);

    static string DesktopName(IntPtr desktop)
    {
        var text = new StringBuilder(256);
        int needed;
        return GetUserObjectInformation(desktop, UOI_NAME, text, text.Capacity * 2, out needed) ? text.ToString() : "?";
    }

    // Runs the work on a fresh thread attached to the current input desktop (a thread with no window or hook may switch).
    static T OnInputDesktop<T>(Func<T> work, T failure, out string error)
    {
        T result = failure;
        string failed = null;
        var thread = new Thread(() =>
        {
            IntPtr desktop = OpenInputDesktop(0, false, GENERIC_ALL);
            if (desktop == IntPtr.Zero) { failed = "OpenInputDesktop failed: " + Marshal.GetLastWin32Error(); return; }
            try
            {
                if (!SetThreadDesktop(desktop)) { failed = "SetThreadDesktop failed: " + Marshal.GetLastWin32Error(); return; }
                result = work();
            }
            catch (Exception exception) { failed = exception.ToString(); }
            finally { CloseDesktop(desktop); }
        });
        thread.Start();
        thread.Join();
        error = failed;
        return result;
    }

    public static string InputDesktopName()
    {
        IntPtr desktop = OpenInputDesktop(0, false, DESKTOP_READOBJECTS);
        if (desktop == IntPtr.Zero) return "?error " + Marshal.GetLastWin32Error();
        try { return DesktopName(desktop); } finally { CloseDesktop(desktop); }
    }

    // One line per top-level window of the named desktop: hwnd|class|visible|pid|title
    public static string[] WindowsOn(string name)
    {
        IntPtr desktop = OpenDesktop(name, 0, false, DESKTOP_READOBJECTS | DESKTOP_ENUMERATE);
        if (desktop == IntPtr.Zero) return new[] { "error|OpenDesktop " + name + " failed " + Marshal.GetLastWin32Error() };
        var lines = new List<string>();
        try
        {
            EnumDesktopWindows(desktop, (hwnd, lparam) =>
            {
                var cls = new StringBuilder(256);
                var title = new StringBuilder(256);
                GetClassName(hwnd, cls, 256);
                GetWindowText(hwnd, title, 256);
                uint pid;
                GetWindowThreadProcessId(hwnd, out pid);
                lines.Add(hwnd.ToInt64() + "|" + cls + "|" + (IsWindowVisible(hwnd) ? 1 : 0) + "|" + pid + "|" + title);
                return true;
            }, IntPtr.Zero);
        }
        finally { CloseDesktop(desktop); }
        return lines.ToArray();
    }

    public static int CloseWindow(long hwnd)
    {
        return PostMessage(new IntPtr(hwnd), 0x0010, IntPtr.Zero, IntPtr.Zero) ? 1 : 0;
    }

    static ushort Vk(string name)
    {
        switch (name.ToUpperInvariant())
        {
            case "CONTROL": return 0x11;
            case "ALT": return 0x12;
            case "SHIFT": return 0x10;
            case "LWIN": return 0x5B;
            case "APPS": return 0x5D;
            case "TAB": return 0x09;
            case "ESCAPE": return 0x1B;
            case "F4": return 0x73;
            case "SNAPSHOT": return 0x2C;
            default:
                if (name.Length == 1) return (ushort)char.ToUpperInvariant(name[0]);
                throw new ArgumentException("unknown key " + name);
        }
    }

    static INPUT KeyInput(ushort vk, bool up)
    {
        uint flags = up ? KEYEVENTF_KEYUP : 0;
        if (vk == 0x5B || vk == 0x5C || vk == 0x5D || vk == 0x2D || vk == 0x2E) flags |= KEYEVENTF_EXTENDEDKEY;
        var input = new INPUT { type = INPUT_KEYBOARD };
        input.u.ki = new KEYBDINPUT { wVk = vk, wScan = (ushort)MapVirtualKey(vk, 0), dwFlags = flags };
        return input;
    }

    // chords: "name=KEY+KEY;..." The last key of each chord is the one whose async state is read (down = reached the system).
    // Returns "name=down|up;..." taken on the input desktop, or "error ...".
    public static string Keys(string chords)
    {
        string error;
        string answer = OnInputDesktop<string>(() =>
        {
            var parts = new List<string>();
            foreach (string chord in chords.Split(new[] { ';' }, StringSplitOptions.RemoveEmptyEntries))
            {
                string[] pair = chord.Split('=');
                string[] keys = pair[1].Split('+');
                var vks = new List<ushort>();
                foreach (string key in keys) vks.Add(Vk(key));
                foreach (ushort vk in vks) SendInput(1, new[] { KeyInput(vk, false) }, Marshal.SizeOf(typeof(INPUT)));
                Thread.Sleep(250);
                bool down = (GetAsyncKeyState(vks[vks.Count - 1]) & 0x8000) != 0;
                for (int i = vks.Count - 1; i >= 0; i--) SendInput(1, new[] { KeyInput(vks[i], true) }, Marshal.SizeOf(typeof(INPUT)));
                Thread.Sleep(150);
                parts.Add(pair[0] + "=" + (down ? "down" : "up"));
            }
            return string.Join(";", parts);
        }, null, out error);
        return answer ?? ("error " + error);
    }

    // A 24-bit BMP of the whole input desktop; returns "ok WxH" or "error ...".
    public static string Screenshot(string path)
    {
        string error;
        string answer = OnInputDesktop<string>(() =>
        {
            int width = GetSystemMetrics(0), height = GetSystemMetrics(1);
            if (width <= 0 || height <= 0) return "error no screen " + width + "x" + height;
            IntPtr screen = GetDC(IntPtr.Zero);
            IntPtr memory = CreateCompatibleDC(screen);
            IntPtr bitmap = CreateCompatibleBitmap(screen, width, height);
            IntPtr old = SelectObject(memory, bitmap);
            try
            {
                if (!BitBlt(memory, 0, 0, width, height, screen, 0, 0, 0x00CC0020)) return "error BitBlt " + Marshal.GetLastWin32Error();
                var info = new byte[40];
                BitConverter.GetBytes(40).CopyTo(info, 0);
                BitConverter.GetBytes(width).CopyTo(info, 4);
                BitConverter.GetBytes(-height).CopyTo(info, 8);
                BitConverter.GetBytes((short)1).CopyTo(info, 12);
                BitConverter.GetBytes((short)24).CopyTo(info, 14);
                int stride = ((width * 3) + 3) & ~3;
                var bits = new byte[stride * height];
                SelectObject(memory, old);
                if (GetDIBits(memory, bitmap, 0, (uint)height, bits, info, 0) == 0) return "error GetDIBits";
                using (var file = new FileStream(path, FileMode.Create))
                using (var writer = new BinaryWriter(file))
                {
                    writer.Write((byte)'B'); writer.Write((byte)'M');
                    writer.Write(54 + bits.Length); writer.Write(0); writer.Write(54);
                    writer.Write(40); writer.Write(width); writer.Write(-height); writer.Write((short)1); writer.Write((short)24);
                    writer.Write(0); writer.Write(bits.Length); writer.Write(0); writer.Write(0); writer.Write(0); writer.Write(0);
                    writer.Write(bits);
                }
                return "ok " + width + "x" + height;
            }
            finally { DeleteObject(bitmap); DeleteDC(memory); ReleaseDC(IntPtr.Zero, screen); }
        }, null, out error);
        return answer ?? ("error " + error);
    }

    static void WriteBmp(string path, byte[] bits, int width, int height)
    {
        using (var file = new FileStream(path, FileMode.Create))
        using (var writer = new BinaryWriter(file))
        {
            writer.Write((byte)'B'); writer.Write((byte)'M');
            writer.Write(54 + bits.Length); writer.Write(0); writer.Write(54);
            writer.Write(40); writer.Write(width); writer.Write(-height); writer.Write((short)1); writer.Write((short)24);
            writer.Write(0); writer.Write(bits.Length); writer.Write(0); writer.Write(0); writer.Write(0); writer.Write(0);
            writer.Write(bits);
        }
    }

    // The first visible top-level window of the input desktop with this class, captured with PrintWindow
    // (PW_RENDERFULLCONTENT), which asks the window to paint itself including GPU-composited WebView2 content
    // that BitBlt of the screen cannot see. Returns "ok WxH colors=N" (N = distinct pixel colours, a flat fill is 1)
    // or "error ...".
    public static string WindowShot(string className, string path)
    {
        string error;
        string answer = OnInputDesktop<string>(() =>
        {
            IntPtr target = IntPtr.Zero;
            EnumDesktopWindowsOfThread((hwnd) =>
            {
                var cls = new StringBuilder(256);
                GetClassName(hwnd, cls, 256);
                if (cls.ToString() == className && IsWindowVisible(hwnd)) { target = hwnd; return false; }
                return true;
            });
            if (target == IntPtr.Zero) return "error no visible " + className + " window";
            RECT rect;
            if (!GetWindowRect(target, out rect)) return "error GetWindowRect " + Marshal.GetLastWin32Error();
            int width = rect.right - rect.left, height = rect.bottom - rect.top;
            if (width <= 0 || height <= 0) return "error empty window " + width + "x" + height;
            IntPtr screen = GetDC(IntPtr.Zero);
            IntPtr memory = CreateCompatibleDC(screen);
            IntPtr bitmap = CreateCompatibleBitmap(screen, width, height);
            IntPtr old = SelectObject(memory, bitmap);
            try
            {
                if (!PrintWindow(target, memory, 2)) return "error PrintWindow " + Marshal.GetLastWin32Error();
                var info = new byte[40];
                BitConverter.GetBytes(40).CopyTo(info, 0);
                BitConverter.GetBytes(width).CopyTo(info, 4);
                BitConverter.GetBytes(-height).CopyTo(info, 8);
                BitConverter.GetBytes((short)1).CopyTo(info, 12);
                BitConverter.GetBytes((short)24).CopyTo(info, 14);
                int stride = ((width * 3) + 3) & ~3;
                var bits = new byte[stride * height];
                SelectObject(memory, old);
                if (GetDIBits(memory, bitmap, 0, (uint)height, bits, info, 0) == 0) return "error GetDIBits";
                var colors = new HashSet<int>();
                for (int y = 0; y < height && colors.Count < 4096; y++)
                    for (int x = 0; x < width; x++)
                    {
                        int i = y * stride + x * 3;
                        colors.Add(bits[i] | (bits[i + 1] << 8) | (bits[i + 2] << 16));
                    }
                WriteBmp(path, bits, width, height);
                return "ok " + width + "x" + height + " colors=" + colors.Count;
            }
            finally { DeleteObject(bitmap); DeleteDC(memory); ReleaseDC(IntPtr.Zero, screen); }
        }, null, out error);
        return answer ?? ("error " + error);
    }

    // EnumWindows on the calling thread's desktop (the thread was attached to the input desktop by OnInputDesktop).
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc proc, IntPtr lparam);
    static void EnumDesktopWindowsOfThread(Func<IntPtr, bool> visit)
    {
        EnumWindows((hwnd, lparam) => visit(hwnd), IntPtr.Zero);
    }

    // The text of every child control of the top-level windows titled `title` on the named desktop, one
    // "class=text" entry per control (used to record what a product dialog says without ever answering it).
    public static string[] DialogText(string desktopName, string title)
    {
        IntPtr desktop = OpenDesktop(desktopName, 0, false, DESKTOP_READOBJECTS | DESKTOP_ENUMERATE);
        if (desktop == IntPtr.Zero) return new[] { "error|OpenDesktop " + desktopName + " failed " + Marshal.GetLastWin32Error() };
        var lines = new List<string>();
        try
        {
            EnumDesktopWindows(desktop, (hwnd, lparam) =>
            {
                var text = new StringBuilder(512);
                GetWindowText(hwnd, text, 512);
                if (text.ToString() != title) return true;
                lines.Add("window " + hwnd.ToInt64() + " visible=" + (IsWindowVisible(hwnd) ? 1 : 0));
                EnumChildWindows(hwnd, (child, p) =>
                {
                    var cls = new StringBuilder(128);
                    var body = new StringBuilder(2048);
                    GetClassName(child, cls, 128);
                    GetWindowText(child, body, 2048);
                    if (body.Length > 0) lines.Add("  " + cls + "=" + body.ToString().Replace("\r", " ").Replace("\n", " "));
                    return true;
                }, IntPtr.Zero);
                return true;
            }, IntPtr.Zero);
        }
        finally { CloseDesktop(desktop); }
        return lines.ToArray();
    }

    // -1 absent, 0 not signalled, 1 signalled.
    public static int EventState(string name)
    {
        IntPtr handle = OpenEvent(SYNCHRONIZE, false, name);
        if (handle == IntPtr.Zero) return -1;
        try { return WaitForSingleObject(handle, 0) == 0 ? 1 : 0; } finally { CloseHandle(handle); }
    }

    static bool WithClipboard(Func<bool> work)
    {
        for (int attempt = 0; attempt < 40; attempt++)
        {
            if (OpenClipboard(IntPtr.Zero))
            {
                try { return work(); } finally { CloseClipboard(); }
            }
            Thread.Sleep(50);
        }
        return false;
    }

    public static bool SetClipboardText(string text)
    {
        return WithClipboard(() =>
        {
            EmptyClipboard();
            byte[] bytes = Encoding.Unicode.GetBytes(text + "\0");
            IntPtr memory = GlobalAlloc(GMEM_MOVEABLE, (UIntPtr)bytes.Length);
            IntPtr target = GlobalLock(memory);
            Marshal.Copy(bytes, 0, target, bytes.Length);
            GlobalUnlock(memory);
            return SetClipboardData(CF_UNICODETEXT, memory) != IntPtr.Zero;
        });
    }

    // Number of formats on the clipboard; -1 when it could not be opened.
    public static int ClipboardFormats()
    {
        int count = -1;
        WithClipboard(() => { count = CountClipboardFormats(); return true; });
        return count;
    }

    public static long ClipboardSequence() { return GetClipboardSequenceNumber(); }
}
