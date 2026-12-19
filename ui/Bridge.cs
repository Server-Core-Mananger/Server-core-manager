using System;
using System.Collections.Generic;
using System.Threading;

namespace ScmUi
{
    // ============================================================
    // C# ↔ Rust 核心桥：界面只负责显示，所有系统数据与动作由 scm_core.dll 提供。
    //   Bridge.Run("gui\\Run-GuiReadyMonitor.ps1", "metrics", null, d => {...});
    // 保留原 runner/mode 调用形状以兼容既有页面的业务代码；
    // 结果封套与旧 runner 一致：{Mode, Stamp, Error, Snap|Data|Items...}。
    // ============================================================
    internal static class Bridge
    {
        private static string _root;

        public static string Root
        {
            get
            {
                if (_root == null)
                {
                    // exe 在 <root>\ui\bin\ScmUi.exe
                    _root = System.IO.Path.GetFullPath(System.IO.Path.Combine(
                        AppDomain.CurrentDomain.BaseDirectory, @"..\.."));
                }
                return _root;
            }
        }

        public static string StatePath
        {
            get { return System.IO.Path.Combine(Root, "state"); }
        }

        public static void Run(string scriptRel, string mode, Dictionary<string, object> args,
                               Action<Dictionary<string, object>> done, Action<string> fail = null,
                               int timeoutMs = 120000, string switches = null)
        {
            ThreadPool.QueueUserWorkItem(_ =>
            {
                try
                {
                    Dictionary<string, object> native;
                    if (!NativeCore.TryInvoke(scriptRel, mode, args, switches, out native))
                        throw new Exception("Rust 核心未实现该接口：" + scriptRel + " / " + mode);
                    object nerr;
                    if (native.TryGetValue("Error", out nerr) && nerr != null && nerr.ToString().Length > 0)
                        throw new Exception(nerr.ToString());
                    if (done != null) done(native);
                }
                catch (Exception ex)
                {
                    if (fail != null) fail(ex.Message);
                }
            });
        }

        // ---------------- JSON 取值帮助 ----------------
        public static Dictionary<string, object> Dict(object o)
        {
            return o as Dictionary<string, object>;
        }

        public static List<Dictionary<string, object>> List(object o)
        {
            var list = new List<Dictionary<string, object>>();
            if (o == null || o is string) return list;
            // 泛型反序列化把 JSON 数组还原成 ArrayList（不是 object[]），两种都要认
            var seq = o as System.Collections.IEnumerable;
            if (seq == null) return list;
            foreach (var item in seq)
            {
                var d = item as Dictionary<string, object>;
                if (d != null) list.Add(d);
            }
            return list;
        }

        public static string Str(Dictionary<string, object> d, string key, string def = "")
        {
            if (d == null) return def;
            object v;
            if (!d.TryGetValue(key, out v) || v == null) return def;
            return v.ToString();
        }

        // 读取字符串数组（例如主机的 Tags），兼容 "单个字符串" 与 JSON 数组两种写法
        public static List<string> StrList(Dictionary<string, object> d, string key)
        {
            var result = new List<string>();
            if (d == null) return result;
            object v;
            if (!d.TryGetValue(key, out v) || v == null) return result;
            if (v is string)
            {
                string one = (string)v;
                if (one.Length > 0) result.Add(one);
                return result;
            }
            var seq = v as System.Collections.IEnumerable;
            if (seq == null) return result;
            foreach (var item in seq)
            {
                if (item == null) continue;
                string s = item.ToString();
                if (s.Length > 0) result.Add(s);
            }
            return result;
        }

        public static double Num(Dictionary<string, object> d, string key, double def = 0)
        {
            if (d == null) return def;
            object v;
            if (!d.TryGetValue(key, out v) || v == null) return def;
            double r;
            if (double.TryParse(v.ToString(), out r)) return r;
            return def;
        }

        public static bool Bool(Dictionary<string, object> d, string key, bool def = false)
        {
            if (d == null) return def;
            object v;
            if (!d.TryGetValue(key, out v) || v == null) return def;
            bool r;
            if (bool.TryParse(v.ToString(), out r)) return r;
            return def;
        }
    }
}
