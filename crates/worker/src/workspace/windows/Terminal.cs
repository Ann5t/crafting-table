using System;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Principal;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading.Tasks;
using Microsoft.Win32.SafeHandles;

namespace CraftingTable.WindowsTools
{
    static class Terminal
    {
        const uint Suspended = 4;
        const uint ExtendedStartup = 0x80000;
        const uint NoWindow = 0x08000000;
        const uint UnicodeEnvironment = 0x400;
        const uint UseStdHandles = 0x100;
        const uint HandleInherit = 1;
        const int AccessAlreadyExists = unchecked((int)0x800700B7);
        const int FileLimit = 8 * 1024;
        static readonly IntPtr HandleList = new IntPtr(0x00020002);
        static readonly IntPtr SecurityCapabilities = new IntPtr(0x00020009);

        [StructLayout(LayoutKind.Sequential)]
        struct Security
        {
            public IntPtr Sid, Capabilities;
            public uint Count, Reserved;
        }

        [StructLayout(LayoutKind.Sequential)]
        struct SecurityAttributes
        {
            public int Size;
            public IntPtr Descriptor;
            public int Inherit;
        }

        [StructLayout(LayoutKind.Sequential)]
        struct Startup
        {
            public int Size;
            public IntPtr Reserved, Desktop, Title;
            public int X, Y, Width, Height, CharsX, CharsY, Fill, Flags;
            public short Show, ReservedSize;
            public IntPtr ReservedBytes, Input, Output, Error;
        }

        [StructLayout(LayoutKind.Sequential)]
        struct Extended
        {
            public Startup Startup;
            public IntPtr Attributes;
        }

        [StructLayout(LayoutKind.Sequential)]
        struct ProcessInfo
        {
            public IntPtr Process, Thread;
            public int ProcessId, ThreadId;
        }

        [DllImport("userenv.dll", CharSet = CharSet.Unicode)]
        static extern int CreateAppContainerProfile(string name, string display, string description,
            IntPtr capabilities, uint count, out IntPtr sid);
        [DllImport("userenv.dll", CharSet = CharSet.Unicode)]
        static extern int DeriveAppContainerSidFromAppContainerName(string name, out IntPtr sid);
        [DllImport("userenv.dll", CharSet = CharSet.Unicode)]
        static extern int GetAppContainerFolderPath(string sid, out IntPtr path);
        [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern bool ConvertSidToStringSidW(IntPtr sid, out IntPtr text);
        [DllImport("advapi32.dll")] static extern IntPtr FreeSid(IntPtr sid);
        [DllImport("kernel32.dll")] static extern IntPtr LocalFree(IntPtr value);
        [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern bool ConvertStringSecurityDescriptorToSecurityDescriptorW(string descriptor,
            uint revision, out IntPtr securityDescriptor, IntPtr descriptorSize);
        [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern bool SetFileSecurityW(string path, uint information, IntPtr securityDescriptor);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool InitializeProcThreadAttributeList(IntPtr list, int count, int flags, ref IntPtr size);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool UpdateProcThreadAttribute(IntPtr list, uint flags, IntPtr attr, IntPtr value,
            IntPtr size, IntPtr previous, IntPtr returned);
        [DllImport("kernel32.dll")] static extern void DeleteProcThreadAttributeList(IntPtr attributes);
        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern bool CreateProcessW(string app, StringBuilder args, IntPtr processAttrs,
            IntPtr threadAttrs, bool inherit, uint flags, IntPtr environment, string cwd,
            ref Extended startup, out ProcessInfo process);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool CreatePipe(out SafeFileHandle reader, out SafeFileHandle writer,
            ref SecurityAttributes attributes, uint size);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool SetHandleInformation(SafeFileHandle handle, uint mask, uint flags);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern SafeFileHandle CreateJobObjectW(IntPtr attrs, IntPtr name);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool AssignProcessToJobObject(SafeFileHandle job, IntPtr process);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool TerminateJobObject(SafeFileHandle job, uint exitCode);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool TerminateProcess(IntPtr process, uint exitCode);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern uint ResumeThread(IntPtr thread);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern uint WaitForSingleObject(IntPtr handle, uint milliseconds);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool GetExitCodeProcess(IntPtr process, out int code);
        [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);
        [DllImport("kernel32.dll")] static extern uint GetOEMCP();

        static void Check(bool success, string message)
        {
            if (!success) throw new Win32Exception(Marshal.GetLastWin32Error(), message);
        }

        sealed class Profile : IDisposable
        {
            internal readonly IntPtr Sid;
            internal readonly string Data, Workspace, Temp;

            internal Profile(string name)
            {
                if (!Regex.IsMatch(name, @"\ACraftingTable\.Workspace\.[0-9a-f]{24}\z"))
                    throw new ArgumentException("Windows 工作目录编号无效。");
                IntPtr sid;
                int hr = CreateAppContainerProfile(name, "Crafting Table workspace",
                    "Crafting Table native workspace", IntPtr.Zero, 0, out sid);
                if (hr == AccessAlreadyExists)
                    hr = DeriveAppContainerSidFromAppContainerName(name, out sid);
                Marshal.ThrowExceptionForHR(hr);
                Sid = sid;
                try
                {
                    IntPtr text;
                    Check(ConvertSidToStringSidW(Sid, out text), "无法读取 Windows 工作目录权限。");
                    try
                    {
                        IntPtr path;
                        Marshal.ThrowExceptionForHR(GetAppContainerFolderPath(Marshal.PtrToStringUni(text), out path));
                        try { Data = Marshal.PtrToStringUni(path); }
                        finally { Marshal.FreeCoTaskMem(path); }
                    }
                    finally { LocalFree(text); }
                    Workspace = Path.Combine(Data, "Workspace");
                    Temp = Path.Combine(Data, "Temp");
                    ConfigureDirectory(Workspace, new SecurityIdentifier(Sid));
                    ConfigureDirectory(Temp, new SecurityIdentifier(Sid));
                }
                catch
                {
                    Dispose();
                    throw;
                }
            }

            public void Dispose() { FreeSid(Sid); }
        }

        static void ConfigureDirectory(string path, SecurityIdentifier sid)
        {
            Directory.CreateDirectory(path);
            var permissions = Directory.GetAccessControl(path, AccessControlSections.Access);
            permissions.SetAccessRule(new FileSystemAccessRule(sid, FileSystemRights.Modify,
                InheritanceFlags.ContainerInherit | InheritanceFlags.ObjectInherit,
                PropagationFlags.None, AccessControlType.Allow));
            Directory.SetAccessControl(path, permissions);
            IntPtr low;
            Check(ConvertStringSecurityDescriptorToSecurityDescriptorW("S:(ML;OICI;NW;;;LW)", 1,
                out low, IntPtr.Zero), "无法设置工作目录完整性。");
            try { Check(SetFileSecurityW(path, 0x10, low), "无法设置工作目录完整性。"); }
            finally { LocalFree(low); }
        }

        internal static string Prepare(string name)
        {
            using (var profile = new Profile(name)) return profile.Workspace;
        }

        static SafeFileHandle[] Pipe()
        {
            var attrs = new SecurityAttributes {
                Size = Marshal.SizeOf(typeof(SecurityAttributes)), Inherit = 1
            };
            SafeFileHandle reader, writer;
            Check(CreatePipe(out reader, out writer, ref attrs, 0), "无法创建终端输出通道。");
            return new[] { reader, writer };
        }

        sealed class Attributes : IDisposable
        {
            internal readonly IntPtr List;
            readonly IntPtr caps, allowed;

            internal Attributes(Profile profile, IntPtr[] handles)
            {
                IntPtr size = IntPtr.Zero;
                InitializeProcThreadAttributeList(IntPtr.Zero, 2, 0, ref size);
                List = Marshal.AllocHGlobal(size);
                if (!InitializeProcThreadAttributeList(List, 2, 0, ref size))
                {
                    Marshal.FreeHGlobal(List);
                    Check(false, "无法创建 Windows 进程属性。");
                }
                caps = Marshal.AllocHGlobal(Marshal.SizeOf(typeof(Security)));
                allowed = Marshal.AllocHGlobal(handles.Length * IntPtr.Size);
                try
                {
                    Marshal.StructureToPtr(new Security { Sid = profile.Sid }, caps, false);
                    for (int i = 0; i < handles.Length; i++)
                        Marshal.WriteIntPtr(allowed, i * IntPtr.Size, handles[i]);
                    Set(SecurityCapabilities, caps, Marshal.SizeOf(typeof(Security)));
                    Set(HandleList, allowed, handles.Length * IntPtr.Size);
                }
                catch
                {
                    Dispose();
                    throw;
                }
            }

            void Set(IntPtr key, IntPtr value, int length)
            {
                Check(UpdateProcThreadAttribute(List, 0, key, value, new IntPtr(length),
                    IntPtr.Zero, IntPtr.Zero), "无法设置 Windows 终端隔离属性。");
            }

            public void Dispose()
            {
                DeleteProcThreadAttributeList(List);
                Marshal.FreeHGlobal(List);
                Marshal.FreeHGlobal(caps);
                Marshal.FreeHGlobal(allowed);
            }
        }

        internal static object Run(string profileName, string cwd, string script, string selected)
        {
            using (var profile = new Profile(profileName))
            {
                var root = profile.Workspace.TrimEnd(Path.DirectorySeparatorChar);
                var directory = Path.GetFullPath(Path.Combine(root, cwd));
                if (!directory.Equals(root, StringComparison.OrdinalIgnoreCase)
                    && !directory.StartsWith(root + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase))
                    throw new ArgumentException("命令目录超出了本轮工作目录。");
                string windows = Environment.GetFolderPath(Environment.SpecialFolder.Windows);
                string system = Path.Combine(windows, "System32");
                if (selected != "" && selected != "cmd" && selected != "powershell")
                    throw new ArgumentException("请选择 Windows cmd 或 PowerShell。");
                bool powershell = selected == "powershell";
                string shell = Path.Combine(system, powershell
                    ? @"WindowsPowerShell\v1.0\powershell.exe" : "cmd.exe");
                string environment = EnvironmentBlock(profile, windows, system);
                string batch = null;
                string commandLine;
                if (powershell)
                {
                    string body = InitializePowerShell(directory) + "\r\n" + script;
                    commandLine = " -NoLogo -NoProfile -NonInteractive -EncodedCommand "
                        + Convert.ToBase64String(Encoding.Unicode.GetBytes(body));
                }
                else
                {
                    batch = Path.Combine(profile.Temp, Guid.NewGuid().ToString("N") + ".cmd");
                    File.WriteAllText(batch, "@chcp 65001 >nul\r\n" + script, new UTF8Encoding(false));
                    commandLine = " /D /Q /S /C \"\"" + batch + "\"\"";
                }
                var args = new StringBuilder("\"" + shell + "\"" + commandLine);
                var stdin = Pipe();
                var stdout = Pipe();
                var stderr = Pipe();
                using (stdin[0]) using (stdin[1])
                using (stdout[0]) using (stdout[1])
                using (stderr[0]) using (stderr[1])
                using (var job = CreateJobObjectW(IntPtr.Zero, IntPtr.Zero))
                {
                    Check(!job.IsInvalid, "无法创建 Windows 命令任务。");
                    stdin[1].Dispose();
                    Check(SetHandleInformation(stdout[0], HandleInherit, 0)
                        && SetHandleInformation(stderr[0], HandleInherit, 0), "无法设置终端通道。");
                    IntPtr[] handles = { stdin[0].DangerousGetHandle(), stdout[1].DangerousGetHandle(), stderr[1].DangerousGetHandle() };
                    try { return Launch(profile, directory, shell, args, environment, handles, job, stdout, stderr); }
                    finally { if (batch != null) File.Delete(batch); }
                }
            }
        }

        static string EnvironmentBlock(Profile profile, string windows, string system)
        {
            return "APPDATA=" + profile.Data + "\0LOCALAPPDATA=" + profile.Data
                + "\0PATH=" + system + ";" + windows + "\0SystemRoot=" + windows
                + "\0TEMP=" + profile.Temp + "\0TMP=" + profile.Temp
                + "\0USERPROFILE=" + profile.Data + "\0windir=" + windows + "\0\0";
        }

        static string InitializePowerShell(string directory)
        {
            // The C: provider can try to inspect folder parents outside the AppContainer.
            string location = "'" + directory.Replace("'", "''") + "'";
            return "[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); "
                + "$ProgressPreference = 'SilentlyContinue'; "
                + "try { [void](New-PSDrive -Name Workspace -PSProvider FileSystem -Root "
                + location + " -ErrorAction Stop); Set-Location -LiteralPath 'Workspace:\\' -ErrorAction Stop } "
                + "catch { Write-Error -ErrorRecord $_; exit 1 }";
        }

        internal static void Serve(string profileName)
        {
            using (var source = Console.OpenStandardInput())
            {
                // Rust joins the helper to its kill-on-close job before sending the first byte.
                if (source.ReadByte() < 0) return;
                using (var profile = new Profile(profileName))
                using (var client = Console.OpenStandardOutput())
                using (var job = CreateJobObjectW(IntPtr.Zero, IntPtr.Zero))
                {
                    Check(!job.IsInvalid, "无法创建 Windows 持久终端任务。");
                    string windows = Environment.GetFolderPath(Environment.SpecialFolder.Windows);
                    string system = Path.Combine(windows, "System32");
                    string shell = Path.Combine(system, @"WindowsPowerShell\v1.0\powershell.exe");
                    var args = new StringBuilder("\"" + shell + "\" -NoLogo -NoProfile -NonInteractive -Command -");
                    var input = Pipe();
                    var output = Pipe();
                    using (input[0]) using (input[1])
                    using (output[0]) using (output[1])
                    {
                        Check(SetHandleInformation(input[1], HandleInherit, 0)
                            && SetHandleInformation(output[0], HandleInherit, 0), "无法安全设置终端通道。");
                        IntPtr stdOut = output[1].DangerousGetHandle();
                        IntPtr[] handles = { input[0].DangerousGetHandle(), stdOut, stdOut };
                        var process = Start(profile, profile.Workspace, shell, args,
                            EnvironmentBlock(profile, windows, system), handles, job);
                        try
                        {
                            input[0].Dispose();
                            output[1].Dispose();
                            using (var commands = new FileStream(input[1], FileAccess.Write))
                            using (var results = new FileStream(output[0], FileAccess.Read))
                            {
                                string initial = Convert.ToBase64String(Encoding.UTF8.GetBytes(InitializePowerShell(profile.Workspace)));
                                byte[] boot = Encoding.ASCII.GetBytes(". ([scriptblock]::Create([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('"
                                    + initial + "'))))\r\n");
                                commands.Write(boot, 0, boot.Length);
                                commands.Flush();
                                var sent = Task.Run(() => Relay(source, commands));
                                var received = Task.Run(() => Relay(results, client));
                                if (Task.WaitAny(sent, received) == 0)
                                    TerminateJobObject(job, 1);
                                received.GetAwaiter().GetResult();
                            }
                        }
                        finally
                        {
                            TerminateJobObject(job, 1);
                            CloseHandle(process.Thread);
                            CloseHandle(process.Process);
                        }
                    }
                }
            }
        }

        static void Relay(Stream input, Stream output)
        {
            var buffer = new byte[4096];
            int count;
            while ((count = input.Read(buffer, 0, buffer.Length)) > 0)
            {
                output.Write(buffer, 0, count);
                output.Flush();
            }
        }

        static ProcessInfo Start(Profile profile, string directory, string shell, StringBuilder args,
            string environment, IntPtr[] handles, SafeFileHandle job)
        {
            var allowed = handles[1] == handles[2] ? new[] { handles[0], handles[1] } : handles;
            using (var attributes = new Attributes(profile, allowed))
            {
                var startup = new Extended {
                    Attributes = attributes.List,
                    Startup = new Startup { Size = Marshal.SizeOf(typeof(Extended)), Flags = (int)UseStdHandles,
                        Input = handles[0], Output = handles[1], Error = handles[2] }
                };
                var env = Marshal.StringToHGlobalUni(environment);
                ProcessInfo process;
                try
                {
                    Check(CreateProcessW(shell, args, IntPtr.Zero, IntPtr.Zero, true,
                        ExtendedStartup | NoWindow | UnicodeEnvironment | Suspended,
                        env, directory, ref startup, out process), "无法启动隔离的 Windows 命令进程。");
                }
                finally { Marshal.FreeHGlobal(env); }

                try
                {
                    Check(AssignProcessToJobObject(job, process.Process), "无法管理 Windows 命令的子进程。");
                    Check(ResumeThread(process.Thread) != uint.MaxValue, "无法启动 Windows 命令。");
                    return process;
                }
                catch
                {
                    TerminateProcess(process.Process, 1);
                    CloseHandle(process.Thread);
                    CloseHandle(process.Process);
                    throw;
                }
            }
        }

        static object Launch(Profile profile, string directory, string shell, StringBuilder args,
            string environment, IntPtr[] handles, SafeFileHandle job,
            SafeFileHandle[] stdout, SafeFileHandle[] stderr)
        {
            var process = Start(profile, directory, shell, args, environment, handles, job);
            var timer = Stopwatch.StartNew();
            try
            {
                stdout[1].Dispose();
                stderr[1].Dispose();
                var output = Task.Run(() => Capture(stdout[0]));
                var error = Task.Run(() => Capture(stderr[0]));
                uint wait = WaitForSingleObject(process.Process, 42000);
                int code = 0;
                if (wait == 0) Check(GetExitCodeProcess(process.Process, out code), "无法读取命令退出值。");
                TerminateJobObject(job, 1);
                Task.WaitAll(output, error);
                return new { status = wait != 0 ? "timeout" : code == 0 ? "ok" : "failed",
                    exit_code = wait == 0 ? (int?)code : null, stdout = output.Result.Item1,
                    stderr = error.Result.Item1, stdout_truncated = output.Result.Item2,
                    stderr_truncated = error.Result.Item2, elapsed_ms = timer.ElapsedMilliseconds };
            }
            finally
            {
                TerminateJobObject(job, 1);
                CloseHandle(process.Thread);
                CloseHandle(process.Process);
            }
        }

        static Tuple<string, bool> Capture(SafeFileHandle handle)
        {
            var buffer = new byte[4096];
            bool truncated = false;
            using (var pipe = new FileStream(handle, FileAccess.Read))
            using (var kept = new MemoryStream())
            {
                int count;
                while ((count = pipe.Read(buffer, 0, buffer.Length)) > 0)
                {
                    int copy = Math.Min(count, FileLimit - (int)kept.Length);
                    kept.Write(buffer, 0, copy);
                    truncated |= copy < count;
                }
                byte[] bytes = kept.ToArray();
                string decoded;
                try { decoded = new UTF8Encoding(false, true).GetString(bytes); }
                catch (DecoderFallbackException) { decoded = Encoding.GetEncoding((int)GetOEMCP()).GetString(bytes); }
                return Tuple.Create(decoded, truncated);
            }
        }
    }
}
