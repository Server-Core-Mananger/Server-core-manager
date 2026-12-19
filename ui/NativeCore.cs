using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
using System.Web.Script.Serialization;

namespace ScmUi
{
    // ============================================================
    // Rust 核心桥：ui\bin\scm_core.dll（MZ 5.1 / Server 2008 R2+）
    // 过渡期：已迁移的 runner/mode 由 Rust 直接返回；返回 __unimplemented 时 Bridge 回退旧 PowerShell runner。
    // ============================================================
    internal static class NativeCore
    {
        private const string Dll = "scm_core.dll";
        private static readonly JavaScriptSerializer Ser = new JavaScriptSerializer { MaxJsonLength = int.MaxValue };
        private static volatile bool _missing;

        [DllImport(Dll, CallingConvention = CallingConvention.Cdecl, EntryPoint = "scm_invoke")]
        private static extern IntPtr ScmInvoke(byte[] req, UIntPtr reqLen, out UIntPtr outLen);

        [DllImport(Dll, CallingConvention = CallingConvention.Cdecl, EntryPoint = "scm_free")]
        private static extern void ScmFree(IntPtr ptr, UIntPtr len);

        [DllImport(Dll, CallingConvention = CallingConvention.Cdecl, EntryPoint = "scm_action_start")]
        private static extern IntPtr ScmActionStart(byte[] req, UIntPtr reqLen, out UIntPtr outLen);

        [DllImport(Dll, CallingConvention = CallingConvention.Cdecl, EntryPoint = "scm_action_status")]
        private static extern IntPtr ScmActionStatus(byte[] runId, UIntPtr len, out UIntPtr outLen);

        [DllImport(Dll, CallingConvention = CallingConvention.Cdecl, EntryPoint = "scm_action_cancel")]
        private static extern IntPtr ScmActionCancel(byte[] runId, UIntPtr len, out UIntPtr outLen);

        private static string TakeString(IntPtr ptr, UIntPtr outLen)
        {
            if (ptr == IntPtr.Zero) return "";
            try
            {
                int len = (int)outLen.ToUInt64();
                byte[] buf = new byte[len];
                Marshal.Copy(ptr, buf, 0, len);
                return Encoding.UTF8.GetString(buf);
            }
            finally
            {
                ScmFree(ptr, outLen);
            }
        }

        private static Dictionary<string, object> CallAction(IntPtr ptr, UIntPtr outLen)
        {
            string resp = TakeString(ptr, outLen);
            if (string.IsNullOrEmpty(resp)) return null;
            return Ser.Deserialize<Dictionary<string, object>>(resp);
        }

        public static Dictionary<string, object> ActionStart(string actionId, Dictionary<string, object> args,
                                                             string logPath, string jobId, string retryOf)
        {
            if (_missing) return null;
            try
            {
                var req = new Dictionary<string, object>
                {
                    { "action", actionId ?? "" },
                    { "args", args ?? new Dictionary<string, object>() },
                    { "logFile", logPath ?? "" },
                    { "jobId", jobId ?? "" },
                    { "retryOf", retryOf ?? "" },
                    { "root", Bridge.Root }
                };
                byte[] bytes = Encoding.UTF8.GetBytes(Ser.Serialize(req));
                UIntPtr outLen;
                IntPtr ptr = ScmActionStart(bytes, (UIntPtr)(uint)bytes.Length, out outLen);
                return CallAction(ptr, outLen);
            }
            catch (DllNotFoundException) { _missing = true; return null; }
            catch (EntryPointNotFoundException) { _missing = true; return null; }
        }

        public static Dictionary<string, object> ActionStatus(string runId)
        {
            if (_missing || string.IsNullOrEmpty(runId)) return null;
            try
            {
                byte[] bytes = Encoding.UTF8.GetBytes(runId);
                UIntPtr outLen;
                IntPtr ptr = ScmActionStatus(bytes, (UIntPtr)(uint)bytes.Length, out outLen);
                return CallAction(ptr, outLen);
            }
            catch { return null; }
        }

        public static void ActionCancel(string runId)
        {
            if (_missing || string.IsNullOrEmpty(runId)) return;
            try
            {
                byte[] bytes = Encoding.UTF8.GetBytes(runId);
                UIntPtr outLen;
                IntPtr ptr = ScmActionCancel(bytes, (UIntPtr)(uint)bytes.Length, out outLen);
                TakeString(ptr, outLen);
            }
            catch { }
        }

        public static bool Available
        {
            get { return !_missing; }
        }

        /// <summary>尝试走 Rust 核心；返回 false 表示未迁移或 DLL 不可用，需要回退 PowerShell。</summary>
        public static bool TryInvoke(string scriptRel, string mode, Dictionary<string, object> args,
                                     string switches, out Dictionary<string, object> result)
        {
            result = null;
            if (_missing) return false;
            try
            {
                var req = new Dictionary<string, object>
                {
                    { "script", scriptRel ?? "" },
                    { "mode", mode ?? "" },
                    { "args", args ?? new Dictionary<string, object>() },
                    { "switches", switches ?? "" },
                    { "root", Bridge.Root }
                };
                string reqJson = Ser.Serialize(req);
                byte[] reqBytes = Encoding.UTF8.GetBytes(reqJson);
                UIntPtr outLen;
                IntPtr ptr = ScmInvoke(reqBytes, (UIntPtr)(uint)reqBytes.Length, out outLen);
                if (ptr == IntPtr.Zero) throw new Exception("scm_invoke 返回空指针");
                string resp;
                ulong len = outLen.ToUInt64();
                try
                {
                    byte[] buf = new byte[(int)len];
                    Marshal.Copy(ptr, buf, 0, buf.Length);
                    resp = Encoding.UTF8.GetString(buf);
                }
                finally
                {
                    ScmFree(ptr, outLen);
                }

                var dict = Ser.Deserialize<Dictionary<string, object>>(resp);
                if (dict == null) return false;
                object flag;
                if (dict.TryGetValue("__unimplemented", out flag) && flag != null &&
                    string.Equals(flag.ToString(), "True", StringComparison.OrdinalIgnoreCase))
                {
                    return false;
                }
                result = dict;
                return true;
            }
            catch (DllNotFoundException)
            {
                _missing = true;
                return false;
            }
            catch (EntryPointNotFoundException)
            {
                _missing = true;
                return false;
            }
        }
    }
}
