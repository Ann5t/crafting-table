using System;
using System.Collections.Generic;
using System.IO;
using System.Text;
using System.Threading;
using System.Web.Script.Serialization;

namespace CraftingTable.WindowsTools
{
    static class Host
    {
        static readonly JavaScriptSerializer Json = new JavaScriptSerializer { MaxJsonLength = 2 * 1024 * 1024 };

        [STAThread]
        static void Main(string[] args)
        {
            if (args.Length == 1 && args[0] == "--isolated-editor")
            {
                Desktop.ConfigureDpi();
                Desktop.RunEditor();
                return;
            }
            Console.InputEncoding = new UTF8Encoding(false);
            Console.OutputEncoding = new UTF8Encoding(false);
            if (args.Length == 2 && args[0] == "--persistent-terminal")
            {
                Terminal.Serve(args[1]);
                return;
            }
            if (args.Length == 1 && args[0] == "--isolated-host")
            {
                // The desktop must be assigned before this thread owns any native windows or hooks.
                var thread = new Thread(Serve);
                thread.SetApartmentState(ApartmentState.MTA);
                thread.Start();
                thread.Join();
                Desktop.CloseRetiredDesktops();
            }
            else Serve();
        }

        static void Serve()
        {
            using (var desktop = new Desktop())
            {
                string line;
                while ((line = Console.ReadLine()) != null)
                {
                    object result;
                    try
                    {
                        var request = Json.Deserialize<Dictionary<string, object>>(line);
                        switch (Text(request, "action"))
                        {
                            case "prepare":
                                result = new { path = Terminal.Prepare(Text(request, "profile")) };
                                break;
                            case "run":
                                result = Terminal.Run(Text(request, "profile"), Text(request, "cwd"),
                                    Text(request, "script"), Text(request, "shell"));
                                break;
                            case "desktop":
                                Desktop.ConfigureDpi();
                                result = desktop.Call((Dictionary<string, object>)request["arguments"]);
                                break;
                            default:
                                result = new { error = "未知的本机工具操作。" };
                                break;
                        }
                    }
                    catch (Exception error) { result = new { error = error.Message }; }
                    Console.WriteLine(Json.Serialize(result));
                }
            }
        }

        internal static string Text(Dictionary<string, object> request, string key)
        {
            object value;
            return request.TryGetValue(key, out value) ? value as string ?? "" : "";
        }

        internal static int Number(Dictionary<string, object> request, string key, int fallback)
        {
            object value;
            return request.TryGetValue(key, out value) && value is int ? (int)value : fallback;
        }
    }
}
