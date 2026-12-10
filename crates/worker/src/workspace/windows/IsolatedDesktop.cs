using System;
using System.Collections;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Windows.Automation;
using System.Windows.Forms;

namespace CraftingTable.WindowsTools
{
    sealed partial class Desktop
    {
        // An ordinary Windows desktop isolates the UI and input queue. It uses the
        // same Windows account, so launch settings come from the device's local registration.
        sealed class PrivateDesktop : IDisposable
        {
            [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
            struct Startup
            {
                public uint Size;
                public string Reserved, DesktopName, Title;
                public uint X, Y, XSize, YSize, XChars, YChars, Fill, Flags;
                public ushort ShowWindow, ReservedBytes;
                public IntPtr ReservedData, Stdin, Stdout, Stderr;
            }

            [StructLayout(LayoutKind.Sequential)]
            struct StartedProcess
            {
                public IntPtr Process, Thread;
                public uint Pid, Tid;
            }

            [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
            static extern IntPtr CreateDesktopW(string name, IntPtr device, IntPtr mode, uint flags,
                uint access, IntPtr security);
            [DllImport("user32.dll", SetLastError = true)]
            static extern bool SetThreadDesktop(IntPtr desktop);
            [DllImport("user32.dll")]
            static extern IntPtr GetThreadDesktop(uint thread);
            [DllImport("user32.dll")]
            static extern IntPtr GetProcessWindowStation();
            [DllImport("user32.dll", SetLastError = true)]
            static extern bool EnumDesktopWindows(IntPtr desktop, EnumCallback callback, IntPtr parameter);
            [DllImport("kernel32.dll")]
            static extern uint GetCurrentThreadId();
            [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
            static extern bool CreateProcessW(string application, StringBuilder command, IntPtr processSecurity,
                IntPtr threadSecurity, bool inherit, uint flags, IntPtr environment, string cwd,
                ref Startup startup, out StartedProcess process);
            [DllImport("kernel32.dll")]
            static extern bool CloseHandle(IntPtr handle);
            [DllImport("kernel32.dll")]
            static extern bool TerminateProcess(IntPtr handle, uint code);
            [DllImport("kernel32.dll")]
            static extern uint WaitForSingleObject(IntPtr handle, uint milliseconds);
            [DllImport("user32.dll")]
            static extern bool PostMessageW(IntPtr hwnd, uint message, IntPtr wparam, IntPtr lparam);

            IntPtr desktop, process;
            readonly IntPtr original;
            internal Window Window { get; private set; }

            internal PrivateDesktop(string nameOfApp, Dictionary<string, object> launch)
            {
                // Query the station of this helper rather than assuming it runs in WinSta0.
                var station = new StringBuilder(128);
                uint needed;
                if (!GetUserObjectInformationW(GetProcessWindowStation(), 2, station,
                    (uint)(station.Capacity * 2), out needed))
                    throw new Win32Exception(Marshal.GetLastWin32Error(), "无法识别 Windows 窗口站。");
                // Windows may retain an empty desktop after its last GUI process
                // exits. Reuse one desktop per environment to bound desktop heap.
                string name = Environment.GetEnvironmentVariable("CRAFTING_TABLE_QA_DESKTOP") == "1"
                    ? "CraftingTable-Background-QA" : "CraftingTable-Background";
                original = GetThreadDesktop(GetCurrentThreadId());
                // ReadObjects | CreateWindow | CreateMenu | Enumerate | WriteObjects.
                // No DESKTOP_SWITCHDESKTOP or cross-account hook access.
                desktop = CreateDesktopW(name, IntPtr.Zero, IntPtr.Zero, 0, 0x00c7, IntPtr.Zero);
                if (desktop == IntPtr.Zero)
                    throw new Win32Exception(Marshal.GetLastWin32Error(), "无法创建独立 Windows 桌面。");
                try
                {
                    if (!SetThreadDesktop(desktop))
                    {
                        var error = new Win32Exception(Marshal.GetLastWin32Error());
                        throw new InvalidOperationException("无法连接独立 Windows 桌面：" + error.Message);
                    }
                    string executable;
                    var args = new List<string>();
                    if (launch == null && nameOfApp == "editor")
                    {
                        executable = typeof(Host).Assembly.Location;
                        args.Add("--isolated-editor");
                    }
                    else if (launch != null)
                    {
                        executable = Host.Text(launch, "executable");
                        if (!Path.IsPathRooted(executable) || !File.Exists(executable))
                            throw new InvalidOperationException("已登记的应用路径不可用。");
                        object supplied;
                        if (launch.TryGetValue("args", out supplied))
                        {
                            var values = supplied as IEnumerable;
                            if (values == null || supplied is string)
                                throw new ArgumentException("已登记的固定参数无效。");
                            foreach (var value in values)
                            {
                                if (!(value is string)) throw new ArgumentException("固定参数须为文本。");
                                args.Add((string)value);
                            }
                        }
                    }
                    else throw new ArgumentException("这个应用未在本机执行端登记。");
                    var startup = new Startup {
                        Size = (uint)Marshal.SizeOf(typeof(Startup)),
                        DesktopName = station + "\\" + name,
                    };
                    StartedProcess child;
                    var command = new StringBuilder(Quote(executable));
                    foreach (var arg in args) command.Append(' ').Append(Quote(arg));
                    if (!CreateProcessW(executable, command,
                        IntPtr.Zero, IntPtr.Zero, false, 0x08000000, IntPtr.Zero,
                        Path.GetDirectoryName(executable), ref startup, out child))
                        throw new Win32Exception(Marshal.GetLastWin32Error(), "无法打开已登记的独立桌面应用。");
                    process = child.Process;
                    CloseHandle(child.Thread);
                    Window = WaitForWindow(child.Pid, nameOfApp == "editor" ? "文本编辑器" : nameOfApp);
                }
                catch
                {
                    Dispose();
                    throw;
                }
            }

            static string Quote(string arg)
            {
                var result = new StringBuilder("\"");
                int slashes = 0;
                foreach (char character in arg)
                {
                    if (character == '\\') { slashes++; continue; }
                    result.Append('\\', character == '"' ? 2 * slashes + 1 : slashes);
                    result.Append(character);
                    slashes = 0;
                }
                return result.Append('\\', 2 * slashes).Append('"').ToString();
            }

            Window WaitForWindow(uint pid, string nameOfApp)
            {
                using (var child = Process.GetProcessById((int)pid))
                {
                    var timer = Stopwatch.StartNew();
                    while (timer.ElapsedMilliseconds < 8000 && !child.HasExited)
                    {
                        Window found = null;
                        EnumDesktopWindows(desktop, (handle, unused) => {
                            uint owner;
                            GetWindowThreadProcessId(handle, out owner);
                            if (owner != pid || !IsWindowVisible(handle)) return true;
                            var title = new StringBuilder(160);
                            if (GetWindowTextW(handle, title, title.Capacity) <= 0) return true;
                            found = new Window {
                                Handle = handle, Process = pid, Started = child.StartTime,
                                Title = title.ToString(), Program = nameOfApp,
                            };
                            return false;
                        }, IntPtr.Zero);
                        if (found != null) return found;
                        Thread.Sleep(35);
                    }
                }
                throw new InvalidOperationException("已启动的应用没有创建独立窗口。请登记能直接创建 Windows 窗口的应用。");
            }

            public void Dispose()
            {
                if (process != IntPtr.Zero)
                {
                    if (Window != null)
                    {
                        uint owner;
                        if (GetWindowThreadProcessId(Window.Handle, out owner) != 0 && owner == Window.Process)
                            PostMessageW(Window.Handle, 0x0010, IntPtr.Zero, IntPtr.Zero);
                    }
                    if (WaitForSingleObject(process, 180) != 0)
                    {
                        TerminateProcess(process, 0);
                        WaitForSingleObject(process, 250);
                    }
                    CloseHandle(process);
                    process = IntPtr.Zero;
                }
                if (desktop != IntPtr.Zero)
                {
                    if (original != IntPtr.Zero) SetThreadDesktop(original);
                    if (!CloseDesktop(desktop)) retiredDesktops.Add(desktop);
                    desktop = IntPtr.Zero;
                }
            }
        }

        [DllImport("user32.dll", SetLastError = true)] static extern bool ScreenToClient(IntPtr hwnd, ref Point point);
        [DllImport("user32.dll")] static extern IntPtr ChildWindowFromPointEx(IntPtr hwnd, Point point, uint flags);
        [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern IntPtr SendMessageTimeoutW(IntPtr hwnd, uint message, IntPtr wparam, IntPtr lparam,
            uint flags, uint timeout, out IntPtr result);
        [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true, EntryPoint = "SendMessageTimeoutW")]
        static extern IntPtr SendEditText(IntPtr hwnd, uint message, IntPtr wparam, string text,
            uint flags, uint timeout, out IntPtr result);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr hwnd,
            StringBuilder name, int length);
        [DllImport("user32.dll", EntryPoint = "GetWindowLongW")] static extern int GetWindowLong(IntPtr hwnd, int index);
        [DllImport("user32.dll")] static extern IntPtr GetParent(IntPtr hwnd);
        [DllImport("user32.dll")] static extern int GetDlgCtrlID(IntPtr hwnd);

        PrivateDesktop isolated;
        IntPtr targetedControl;
        AutomationElement targetedElement;
        static readonly List<IntPtr> retiredDesktops = new List<IntPtr>();

        internal static void CloseRetiredDesktops()
        {
            // UI Automation can keep native windows on its thread after the
            // application closes. Release desktop handles once that thread is gone.
            foreach (var desktop in retiredDesktops) CloseDesktop(desktop);
            retiredDesktops.Clear();
        }

        internal static void RunEditor()
        {
            using (var form = new Form())
            using (var content = new TextBox())
            using (var preview = new Label())
            using (var show = new Button())
            {
                Application.EnableVisualStyles();
                form.Text = "工作台独立文本编辑器";
                form.StartPosition = FormStartPosition.Manual;
                form.Location = new System.Drawing.Point(36, 36);
                form.ClientSize = new Size(495, 282);
                content.AccessibleName = "正文";
                content.Multiline = true;
                content.ScrollBars = ScrollBars.Vertical;
                content.SetBounds(18, 18, 459, 130);
                show.Text = "预览正文";
                show.SetBounds(18, 158, 100, 33);
                preview.SetBounds(18, 204, 459, 60);
                preview.Text = "正文预览";
                show.Click += (sender, args) => { preview.Text = "正文预览：" + content.Text; };
                form.Controls.AddRange(new Control[] { content, show, preview });
                Application.Run(form);
            }
        }

        static IntPtr PositionArgument(Point point)
        {
            return new IntPtr(unchecked((int)((uint)(ushort)point.X | ((uint)(ushort)point.Y << 16))));
        }

        void Message(IntPtr handle, uint message, IntPtr wparam, IntPtr lparam)
        {
            CheckTarget(handle);
            IntPtr ignored;
            if (SendMessageTimeoutW(handle, message, wparam, lparam, 0x0002, 800, out ignored) == IntPtr.Zero)
                throw new InvalidOperationException("独立窗口没有接收这次操作。");
        }

        void CheckTarget(IntPtr handle)
        {
            uint pid;
            GetWindowThreadProcessId(handle, out pid);
            if (pid != window.Process || GetAncestor(handle, Root) != window.Handle)
                throw new InvalidOperationException("操作必须位于本轮打开的独立窗口。");
        }

        IntPtr TargetAt(Point point)
        {
            IntPtr control = window.Handle;
            for (int depth = 0; depth < 12; depth++)
            {
                var client = point;
                if (!ScreenToClient(control, ref client))
                    throw new InvalidOperationException("无法读取独立窗口里的坐标。");
                // Skip invisible, disabled, and transparent children.
                var nested = ChildWindowFromPointEx(control, client, 0x0007);
                if (nested == IntPtr.Zero || nested == control) break;
                CheckTarget(nested);
                control = nested;
            }
            return control;
        }

        void IsolatedPointer(string action, int x, int y, int delta, AutomationElement element)
        {
            var screen = new Point(x, y);
            var target = TargetAt(screen);
            if (action == "scroll")
            {
                Message(target, 0x020a, new IntPtr(delta << 16), PositionArgument(screen));
                return;
            }
            targetedControl = target;
            targetedElement = element;
            object pattern;
            if (target == window.Handle && element != null
                && element.TryGetCurrentPattern(InvokePattern.Pattern, out pattern))
            {
                ((InvokePattern)pattern).Invoke();
                return;
            }
            if (TryClickPushButton(target)) return;
            var client = screen;
            if (!ScreenToClient(target, ref client))
                throw new InvalidOperationException("无法定位独立窗口控件。");
            var position = PositionArgument(client);
            Message(target, 0x0200, IntPtr.Zero, position);
            Message(target, 0x0201, new IntPtr(1), position);
            Message(target, 0x0202, IntPtr.Zero, position);
        }

        static string ControlClass(IntPtr handle)
        {
            var name = new StringBuilder(96);
            GetClassNameW(handle, name, name.Capacity);
            return name.ToString();
        }

        bool TryClickPushButton(IntPtr target)
        {
            var kind = ControlClass(target);
            bool winForms = kind.StartsWith("WindowsForms10.BUTTON.", StringComparison.OrdinalIgnoreCase);
            if (!winForms && !kind.Equals("Button", StringComparison.OrdinalIgnoreCase)) return false;
            int style = GetWindowLong(target, -16) & 0x000f;
            if (style != 0 && style != 1 && !(winForms && style == 0x000b)) return false;
            var parent = GetParent(target);
            int id = GetDlgCtrlID(target);
            if (parent == IntPtr.Zero || id == 0) return false;
            // A native push button reports BN_CLICKED to its parent through WM_COMMAND.
            // Route that notification directly so overlapping private windows need no mouse capture.
            Message(parent, 0x0111, new IntPtr(id & 0xffff), target);
            return true;
        }

        void IsolatedType(string text)
        {
            if (targetedControl == IntPtr.Zero)
                throw new InvalidOperationException("请先点击独立窗口里的正文输入框。");
            CheckTarget(targetedControl);
            var kind = ControlClass(targetedControl);
            if (!(kind.Equals("Edit", StringComparison.OrdinalIgnoreCase)
                || kind.StartsWith("WindowsForms10.EDIT.", StringComparison.OrdinalIgnoreCase))
                || (GetWindowLong(targetedControl, -16) & (0x0020 | 0x0800)) != 0)
            {
                var element = targetedElement;
                object pattern;
                if (element == null || element.Current.ProcessId != (int)window.Process
                    || element.Current.IsPassword || !element.Current.IsEnabled
                    || !element.TryGetCurrentPattern(ValuePattern.Pattern, out pattern))
                    throw new InvalidOperationException("请先点击独立窗口内普通的可编辑字段。");
                var value = (ValuePattern)pattern;
                string original = value.Current.Value ?? "";
                if (value.Current.IsReadOnly || original.Length > 16000)
                    throw new InvalidOperationException("这个独立窗口字段当前不能继续输入。");
                value.SetValue(original + text);
                return;
            }
            IntPtr ignored;
            // EM_REPLACESEL forwards Unicode directly to the selected native edit control.
            if (SendEditText(targetedControl, 0x00c2, new IntPtr(1), text, 0x0002, 800, out ignored) == IntPtr.Zero)
                throw new InvalidOperationException("独立窗口没有接收文字。");
        }

        void IsolatedKey(ushort code)
        {
            if (targetedControl == IntPtr.Zero)
                throw new InvalidOperationException("请先点击独立窗口中的目标控件。");
            Message(targetedControl, 0x0100, new IntPtr(code), new IntPtr(1));
            Message(targetedControl, 0x0101, new IntPtr(code), new IntPtr(unchecked((int)0xc0000001)));
        }
    }
}
