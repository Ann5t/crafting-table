using System;
using System.Collections.Generic;
using System.IO;
using System.Text;
using System.Web.Script.Serialization;

namespace CraftingTable.WindowsTools
{
    static class Host
    {
        static readonly JavaScriptSerializer Json = new JavaScriptSerializer { MaxJsonLength = 2 * 1024 * 1024 };

        [STAThread]
        static void Main()
        {
            Console.InputEncoding = new UTF8Encoding(false);
            Console.OutputEncoding = new UTF8Encoding(false);
            var desktop = new Desktop();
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
                catch (Exception error)
                {
                    result = new { error = error.Message };
                }
                Console.WriteLine(Json.Serialize(result));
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
