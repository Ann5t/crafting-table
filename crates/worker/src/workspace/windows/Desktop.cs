using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Imaging;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Windows.Automation;
using System.Windows.Forms;

namespace CraftingTable.WindowsTools
{
    sealed partial class Desktop : IDisposable
    {
        const uint Mouse = 0;
        const uint Keyboard = 1;
        const uint KeyUp = 0x0002;
        const uint UnicodeKey = 0x0004;
        const uint LeftDown = 0x0002;
        const uint LeftUp = 0x0004;
        const uint Wheel = 0x0800;
        const uint Root = 2;
        const int WindowLimit = 120;
        const int ControlLimit = 96;

        static readonly HashSet<string> Unsupported = new HashSet<string>(StringComparer.OrdinalIgnoreCase) {
            "ApplicationFrameHost", "ShellExperienceHost", "StartMenuExperienceHost", "SearchHost",
            "SystemSettings", "Taskmgr", "Registry", "regedit", "mmc", "explorer",
            "CredentialUIBroker", "LogonUI", "LockApp", "consent", "Winlogon",
            "cmd", "powershell", "pwsh", "conhost", "WindowsTerminal", "Code", "WindowsSandbox",
            "msedge", "chrome", "firefox", "CraftingTable", "crafting-table", "codex",
        };

        delegate bool EnumCallback(IntPtr handle, IntPtr unused);

        [StructLayout(LayoutKind.Sequential)]
        struct Rect
        {
            public int Left, Top, Right, Bottom;
            internal Rectangle Rectangle { get { return Rectangle.FromLTRB(Left, Top, Right, Bottom); } }
        }

        [StructLayout(LayoutKind.Sequential)]
        struct Point
        {
            public int X, Y;
            internal Point(int x, int y) { X = x; Y = y; }
        }

        [StructLayout(LayoutKind.Sequential)]
        struct MouseInput
        {
            public int X, Y;
            public uint Data, Flags, Time;
            public UIntPtr Extra;
        }

        [StructLayout(LayoutKind.Sequential)]
        struct KeyboardInput
        {
            public ushort Key, Scan;
            public uint Flags, Time;
            public UIntPtr Extra;
        }

        [StructLayout(LayoutKind.Explicit)]
        struct InputData
        {
            [FieldOffset(0)] public MouseInput Mouse;
            [FieldOffset(0)] public KeyboardInput Keyboard;
        }

        [StructLayout(LayoutKind.Sequential)]
        struct Input
        {
            public uint Type;
            public InputData Data;
        }

        [DllImport("user32.dll")] static extern bool EnumWindows(EnumCallback callback, IntPtr parameter);
        [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
        [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr handle);
        [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr handle);
        [DllImport("user32.dll")] static extern bool IsIconic(IntPtr handle);
        [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr handle, out Rect rect);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowTextW(IntPtr handle, StringBuilder title, int length);
        [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr handle, out uint process);
        [DllImport("user32.dll")] static extern IntPtr GetAncestor(IntPtr handle, uint flag);
        [DllImport("user32.dll")] static extern IntPtr WindowFromPoint(Point point);
        [DllImport("user32.dll")] static extern int GetSystemMetrics(int index);
        [DllImport("user32.dll", SetLastError = true)] static extern uint SendInput(uint count, Input[] inputs, int size);
        [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr handle, IntPtr dc, uint flags);
        [DllImport("user32.dll")] static extern bool SetProcessDpiAwarenessContext(IntPtr context);
        [DllImport("user32.dll", SetLastError = true)] static extern IntPtr OpenInputDesktop(uint flags, bool inherit, uint access);
        [DllImport("user32.dll")] static extern bool CloseDesktop(IntPtr desktop);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern bool GetUserObjectInformationW(
            IntPtr item, int index, StringBuilder value, uint length, out uint needed);

        sealed class Window
        {
            internal IntPtr Handle;
            internal uint Process;
            internal DateTime Started;
            internal string Title, Program;
            public override string ToString() { return Title + "  ·  " + Program; }
        }

        sealed class ControlItem
        {
            internal AutomationElement Element;
            internal string Name, Kind;
        }

        Window window;
        Rectangle observed;
        object pointer;
        int revision;
        bool selectionAttempted;
        readonly List<ControlItem> controls = new List<ControlItem>();
        string Mode { get { return isolated == null ? "shared" : "isolated"; } }

        public void Dispose()
        {
            if (isolated != null) isolated.Dispose();
        }

        internal static void ConfigureDpi()
        {
            try { SetProcessDpiAwarenessContext(new IntPtr(-4)); }
            catch (EntryPointNotFoundException) { }
        }

        internal object Call(Dictionary<string, object> request)
        {
            string action = Host.Text(request, "action");
            if (action == "open")
            {
                if (selectionAttempted)
                    throw new InvalidOperationException("本轮已经选择了 Windows 窗口。");
                object launch;
                request.TryGetValue("launch", out launch);
                isolated = new PrivateDesktop(Host.Text(request, "app"),
                    launch as Dictionary<string, object>);
                window = isolated.Window;
                selectionAttempted = true;
                return new { ok = true, window = window.Title, program = window.Program, mode = Mode };
            }
            if (action == "select")
            {
                if (selectionAttempted)
                    throw new InvalidOperationException("本轮的窗口选择已结束。");
                selectionAttempted = true;
                window = Pick();
                if (window == null) return new { error = "Windows 用户取消了窗口选择。" };
                SetForegroundWindow(window.Handle);
                return new { window = window.Title, program = window.Program, mode = Mode };
            }

            var bounds = ActiveBounds();
            if (action == "frame") return Frame(bounds);
            if (action == "read") return Observe(bounds, false);
            if (action == "screenshot") return Observe(bounds, true);
            if (Host.Number(request, "revision", -1) != revision || bounds != observed)
                throw new InvalidOperationException("窗口已变化，请重新读取窗口后再操作。");

            if (action == "type")
            {
                string text = Host.Text(request, "text");
                if (text.Length > 2000) throw new ArgumentException("单次输入最多 2000 字符。");
                if (isolated != null) IsolatedType(text);
                else
                {
                    var focused = AutomationElement.FocusedElement;
                    if (focused == null || focused.Current.IsPassword || focused.Current.ProcessId != (int)window.Process)
                        throw new InvalidOperationException("请先在选定窗口内聚焦一个普通文本字段。");
                    var inputs = new Input[text.Length * 2];
                    for (int i = 0; i < text.Length; i++)
                    {
                        inputs[i * 2] = Key(0, text[i], UnicodeKey);
                        inputs[i * 2 + 1] = Key(0, text[i], UnicodeKey | KeyUp);
                    }
                    Send(inputs);
                }
            }
            else if (action == "key")
            {
                var keys = new Dictionary<string, ushort> {
                    {"Tab", 0x09}, {"Enter", 0x0D}, {"Escape", 0x1B}, {"Backspace", 0x08},
                    {"Left", 0x25}, {"Up", 0x26}, {"Right", 0x27}, {"Down", 0x28},
                };
                ushort code;
                if (!keys.TryGetValue(Host.Text(request, "key"), out code))
                    throw new ArgumentException("该桌面按键未开放。");
                if (isolated != null) IsolatedKey(code);
                else Send(new[] { Key(code, 0, 0), Key(code, 0, KeyUp) });
            }
            else if (action == "click" || action == "scroll")
            {
                int reference = Host.Number(request, "ref", -1);
                int x, y;
                AutomationElement element = null;
                if (reference > 0 && reference <= controls.Count && action == "click")
                {
                    element = controls[reference - 1].Element;
                    var item = element.Current;
                    if (item.ProcessId != (int)window.Process || item.IsPassword || !item.IsEnabled
                        || item.IsOffscreen || item.Name != controls[reference - 1].Name)
                        throw new InvalidOperationException("控件已变化，请重新读取窗口。");
                    var rect = item.BoundingRectangle;
                    x = (int)(rect.X + rect.Width / 2);
                    y = (int)(rect.Y + rect.Height / 2);
                }
                else
                {
                    int px = Host.Number(request, "x", -1), py = Host.Number(request, "y", -1);
                    if (px < 0 || px > 999 || py < 0 || py > 999)
                        throw new ArgumentException("请提供位于选定窗口内的截图坐标。");
                    x = bounds.Left + bounds.Width * px / 1000;
                    y = bounds.Top + bounds.Height * py / 1000;
                }
                if (!bounds.Contains(x, y) || (isolated == null
                    && GetAncestor(WindowFromPoint(new Point(x, y)), Root) != window.Handle))
                    throw new InvalidOperationException("这个位置不在选定窗口的可操作区域。");
                int delta = Host.Number(request, "delta", 0);
                if (action == "scroll" && (delta < -960 || delta > 960))
                    throw new ArgumentException("桌面滚动量超出范围。");
                if (isolated != null)
                {
                    IsolatedPointer(action, x, y, delta, element);
                }
                else
                {
                    var move = MoveCursor(x, y);
                    Send(action == "click" ? new[] { move, MouseEvent(LeftDown, 0), MouseEvent(LeftUp, 0) }
                        : new[] { move, MouseEvent(Wheel, unchecked((uint)delta)) });
                }
                pointer = new { x = (x - bounds.Left) * 1000 / bounds.Width,
                    y = (y - bounds.Top) * 1000 / bounds.Height };
            }
            else
            {
                throw new ArgumentException("桌面操作无效。");
            }
            return new { ok = true, window = window.Title, program = window.Program,
                mode = Mode, pointer, message = "请重新读取窗口，核对操作结果。" };
        }

        static Input Key(ushort key, ushort scan, uint flags)
        {
            return new Input { Type = Keyboard, Data = new InputData {
                Keyboard = new KeyboardInput { Key = key, Scan = scan, Flags = flags } } };
        }

        static Input MouseEvent(uint flags, uint data)
        {
            return new Input { Type = Mouse, Data = new InputData { Mouse = new MouseInput { Flags = flags, Data = data } } };
        }

        static Input MoveCursor(int x, int y)
        {
            int left = GetSystemMetrics(76), top = GetSystemMetrics(77);
            int width = GetSystemMetrics(78), height = GetSystemMetrics(79);
            if (width <= 1 || height <= 1 || x < left || x >= left + width || y < top || y >= top + height)
                throw new InvalidOperationException("点击位置不在可见的 Windows 桌面内。");
            return new Input { Type = Mouse, Data = new InputData { Mouse = new MouseInput {
                X = (int)((x - left) * 65535L / (width - 1)),
                Y = (int)((y - top) * 65535L / (height - 1)),
                Flags = 0x8001 | 0x4000,
            } } };
        }

        void Send(Input[] inputs)
        {
            ActiveBounds();
            if (inputs.Length > 0 && SendInput((uint)inputs.Length, inputs, Marshal.SizeOf(typeof(Input))) != inputs.Length)
                throw new InvalidOperationException("Windows 没有接收选定窗口的输入。");
        }

        static bool Interactive()
        {
            IntPtr desktop = OpenInputDesktop(0, false, 0x0001);
            if (desktop == IntPtr.Zero) return false;
            try
            {
                var name = new StringBuilder(128);
                uint needed;
                return GetUserObjectInformationW(desktop, 2, name, (uint)(name.Capacity * 2), out needed)
                    && name.ToString().Equals("Default", StringComparison.OrdinalIgnoreCase);
            }
            finally { CloseDesktop(desktop); }
        }

        Rectangle ActiveBounds()
        {
            if (window == null) throw new InvalidOperationException("先让 Windows 用户选择本轮可以操作的窗口。");
            if (isolated == null && !Interactive()) throw new InvalidOperationException("请解锁 Windows 桌面后继续。");
            uint pid;
            GetWindowThreadProcessId(window.Handle, out pid);
            if (pid != window.Process || !IsWindowVisible(window.Handle) || IsIconic(window.Handle))
                throw new InvalidOperationException("选定窗口已关闭或最小化。");
            using (var process = Process.GetProcessById((int)pid))
            {
                if (process.StartTime != window.Started)
                    throw new InvalidOperationException("选定窗口所属进程已更换。");
            }
            if (isolated == null && GetForegroundWindow() != window.Handle)
                throw new InvalidOperationException("选定窗口不在前台。请在 Windows 打开该窗口后继续。");
            Rect rect;
            if (!GetWindowRect(window.Handle, out rect))
                throw new InvalidOperationException("无法读取选定窗口的位置。");
            var bounds = rect.Rectangle;
            if (bounds.Width <= 0 || bounds.Height <= 0
                || bounds.Width > 8192 || bounds.Height > 8192)
                throw new InvalidOperationException("窗口尺寸超出当前支持范围。");
            return bounds;
        }

        object Observe(Rectangle bounds, bool picture)
        {
            controls.Clear();
            observed = bounds;
            revision++;
            var root = AutomationElement.FromHandle(window.Handle);
            var walker = TreeWalker.ControlViewWalker;
            var pending = new Queue<AutomationElement>();
            pending.Enqueue(root);
            var visited = 0;
            while (pending.Count > 0 && visited++ < 160 && controls.Count < ControlLimit)
            {
                var item = pending.Dequeue();
                try
                {
                    var info = item.Current;
                    if (info.ProcessId != (int)window.Process || info.IsPassword) continue;
                    if (info.IsEnabled && !info.IsOffscreen)
                        controls.Add(new ControlItem {
                            Element = item,
                            Name = info.Name ?? "",
                            Kind = info.LocalizedControlType ?? "",
                        });
                    for (var child = walker.GetFirstChild(item); child != null && pending.Count < 120;
                        child = walker.GetNextSibling(child))
                        pending.Enqueue(child);
                }
                catch (ElementNotAvailableException) { }
            }
            var visible = new List<object>();
            for (int i = 0; i < controls.Count; i++)
            {
                var item = controls[i];
                visible.Add(new { @ref = i + 1, label = item.Name.Substring(0, Math.Min(240, item.Name.Length)),
                    type = item.Kind });
            }
            if (!picture) return new { window = window.Title, program = window.Program,
                mode = Mode, pointer, revision, controls = visible };
            return new { window = window.Title, program = window.Program, mode = Mode, pointer,
                revision, controls = visible, name = window.Title + "（revision " + revision + "，坐标 0–999）",
                image = new { data = Picture(bounds) } };
        }

        object Frame(Rectangle bounds)
        {
            return new { window = window.Title, program = window.Program, mode = Mode, pointer,
                name = window.Title, image = new { data = Picture(bounds) } };
        }

        string Picture(Rectangle bounds)
        {
            using (var bitmap = new Bitmap(bounds.Width, bounds.Height, PixelFormat.Format24bppRgb))
            {
                using (var graphics = Graphics.FromImage(bitmap))
                {
                    var dc = graphics.GetHdc();
                    bool painted;
                    try { painted = PrintWindow(window.Handle, dc, 2); }
                    finally { graphics.ReleaseHdc(dc); }
                    if (!painted)
                        throw new InvalidOperationException("Windows 无法截取这个窗口。");
                }
                var scale = Math.Min(1.0, 1200.0 / Math.Max(bitmap.Width, bitmap.Height));
                using (var scaled = new Bitmap(Math.Max(1, (int)(bounds.Width * scale)),
                    Math.Max(1, (int)(bounds.Height * scale)), PixelFormat.Format24bppRgb))
                using (var image = new MemoryStream())
                {
                    using (var graphics = Graphics.FromImage(scaled))
                    {
                        graphics.InterpolationMode = InterpolationMode.HighQualityBilinear;
                        graphics.DrawImage(bitmap, 0, 0, scaled.Width, scaled.Height);
                    }
                    scaled.Save(image, ImageFormat.Jpeg);
                    return Convert.ToBase64String(image.ToArray());
                }
            }
        }

        static Window Pick()
        {
            if (!Interactive()) throw new InvalidOperationException("请先登录并解锁这台 Windows 电脑。");
            var windows = new List<Window>();
            EnumWindows((handle, unused) => {
                if (windows.Count >= WindowLimit) return false;
                if (!IsWindowVisible(handle) || IsIconic(handle)) return true;
                var title = new StringBuilder(220);
                if (GetWindowTextW(handle, title, title.Capacity) <= 0) return true;
                uint pid;
                GetWindowThreadProcessId(handle, out pid);
                try
                {
                    using (var process = Process.GetProcessById((int)pid))
                    {
                        var program = process.ProcessName;
                        if (Unsupported.Contains(program) || program.StartsWith("CraftingTable", StringComparison.OrdinalIgnoreCase)
                            || program.StartsWith("crafting-table", StringComparison.OrdinalIgnoreCase))
                            return true;
                        windows.Add(new Window { Handle = handle, Process = pid, Started = process.StartTime,
                            Title = title.ToString(), Program = program });
                    }
                }
                catch (Exception) { }
                return true;
            }, IntPtr.Zero);
            if (windows.Count == 0) throw new InvalidOperationException("请先打开要操作的 Windows 应用。");

            using (var form = new Form())
            using (var list = new ListBox())
            using (var hint = new Label())
            using (var accept = new Button())
            using (var cancel = new Button())
            using (var timer = new Timer())
            {
                form.Text = "工作台 · 选择操作窗口";
                form.ClientSize = new Size(490, 290);
                form.StartPosition = FormStartPosition.CenterScreen;
                form.FormBorderStyle = FormBorderStyle.FixedDialog;
                form.MaximizeBox = form.MinimizeBox = false;
                form.TopMost = true;
                form.AutoScaleMode = AutoScaleMode.Dpi;
                hint.Text = "选择本轮可以读取和操作的窗口";
                hint.SetBounds(14, 16, 450, 28);
                list.SetBounds(14, 48, 462, 182);
                list.Items.AddRange(windows.ToArray());
                accept.Text = "使用窗口";
                accept.SetBounds(370, 240, 106, 34);
                accept.DialogResult = DialogResult.OK;
                accept.Enabled = false;
                list.SelectedIndexChanged += (sender, args) => { accept.Enabled = list.SelectedIndex >= 0; };
                cancel.Text = "取消";
                cancel.DialogResult = DialogResult.Cancel;
                cancel.SetBounds(254, 240, 104, 34);
                form.Controls.AddRange(new Control[] { hint, list, cancel, accept });
                form.CancelButton = cancel;
                form.AcceptButton = accept;
                timer.Interval = 45000;
                timer.Tick += (sender, args) => form.Close();
                timer.Start();
                return form.ShowDialog() == DialogResult.OK ? list.SelectedItem as Window : null;
            }
        }
    }
}
