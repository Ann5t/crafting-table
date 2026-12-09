using System;
using System.Collections;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Threading;
using System.Threading.Tasks;
using System.Web.Script.Serialization;
using System.Windows.Forms;

namespace CraftingTable.WindowsTools
{
    sealed partial class Desktop
    {
        [STAThread]
        static void Main()
        {
            ConfigureDpi();
            using (var form = new Form())
            using (var button = new Button())
            using (var field = new TextBox())
            {
                form.Text = "Crafting Table desktop test window";
                form.StartPosition = FormStartPosition.CenterScreen;
                form.TopMost = true;
                form.ClientSize = new Size(360, 145);
                button.Text = "Record fixture click";
                button.SetBounds(14, 18, 200, 36);
                field.SetBounds(14, 66, 290, 32);
                form.Controls.AddRange(new Control[] { button, field });
                int clicked = 0;
                button.Click += (source, value) => Interlocked.Exchange(ref clicked, 1);
                int failure = 0;
                form.Shown += (source, value) => {
                    form.Activate();
                    var handle = form.Handle;
                    Task.Run(() => {
                        try
                        {
                            var desk = new Desktop();
                            bool blocked = false;
                            try { desk.Call(Request("read")); }
                            catch (InvalidOperationException) { blocked = true; }
                            if (!blocked) throw new Exception("A window was readable before it was selected.");

                            using (var process = Process.GetCurrentProcess())
                            {
                                desk.window = new Window { Handle = handle, Process = (uint)process.Id,
                                    Title = "Crafting Table desktop test window", Program = process.ProcessName,
                                    Started = process.StartTime };
                            }
                            Wait(() => GetForegroundWindow() == handle, "The fixture window was never foreground.");
                            var read = AsObject(desk.Call(Request("read")));
                            var controls = (ArrayList)read["controls"];
                            int reference = 0;
                            foreach (var item in controls)
                            {
                                var control = (Dictionary<string, object>)item;
                                if ((string)control["label"] == "Record fixture click")
                                    reference = (int)control["ref"];
                            }
                            if (reference == 0) throw new Exception("Window controls not returned.");
                            var click = Request("click");
                            click["revision"] = read["revision"];
                            click["ref"] = reference;
                            desk.Call(click);
                            Wait(() => Interlocked.CompareExchange(ref clicked, 0, 0) == 1, "Native click did not reach the fixture.");

                            form.Invoke(new MethodInvoker(() => field.Focus()));
                            var screen = AsObject(desk.Call(Request("screenshot")));
                            var image = (Dictionary<string, object>)screen["image"];
                            byte[] jpeg = Convert.FromBase64String((string)image["data"]);
                            if (jpeg.Length < 256 || jpeg[0] != 255 || jpeg[1] != 216)
                                throw new Exception("Screenshot was missing or invalid.");

                            var type = Request("type");
                            type["text"] = "桌面验收";
                            type["revision"] = screen["revision"];
                            desk.Call(type);
                            Wait(() => (string)form.Invoke(new Func<string>(() => field.Text)) == "桌面验收",
                                "Native Unicode input did not reach the fixture.");

                            // Older observations and coordinates outside the chosen window are rejected.
                            var stale = Request("click");
                            stale["revision"] = 0;
                            stale["x"] = 1000;
                            stale["y"] = 1000;
                            try { desk.Call(stale); throw new Exception("An old desktop observation was accepted."); }
                            catch (InvalidOperationException) { }
                            Console.WriteLine("PASS actual window controls, JPEG capture, pointer click and Unicode input");
                        }
                        catch (Exception error)
                        {
                            failure = 1;
                            Console.Error.WriteLine(error);
                        }
                        finally { form.BeginInvoke(new MethodInvoker(form.Close)); }
                    });
                };
                Application.Run(form);
                Environment.ExitCode = failure;
            }
        }

        static Dictionary<string, object> Request(string action)
        {
            return new Dictionary<string, object> { { "action", action } };
        }

        static Dictionary<string, object> AsObject(object value)
        {
            var json = new JavaScriptSerializer();
            return json.Deserialize<Dictionary<string, object>>(json.Serialize(value));
        }

        static void Wait(Func<bool> condition, string message)
        {
            var stop = DateTime.UtcNow.AddSeconds(28);
            while (!condition())
            {
                if (DateTime.UtcNow >= stop) throw new Exception(message);
                Thread.Sleep(25);
            }
        }
    }
}
