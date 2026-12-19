using System;
using System.Collections.Generic;
using System.IO;
using System.Text;
using System.Threading;

namespace ScmUi
{
    internal sealed class ActionRunResult
    {
        public string ActionId = "";
        public string JobId = "";
        public string LogPath = "";
        public int ExitCode = -1;
        public double Seconds;
    }

    // ============================================================
    // 动作层：界面只负责“点一下”，真正的执行由 Rust 核心（scm_core.dll）在后台线程完成。
    // 任务记录、审计、日志落盘都由 Rust 负责；这里只做：
    //   1. 任务编号（界面先看到，Rust 用同一个 Id 落盘）
    //   2. 增量读取日志文件喂回界面运行日志栏
    //   3. 取消（通知 Rust 标记取消）
    // 同一时间只允许一个动作。
    // ============================================================
    internal static class Actions
    {
        private sealed class Run
        {
            public string NativeRunId;
            public ActionRunResult Result;
            public string TempDir;
            public DateTime Start;
            public bool Canceled;
        }

        private static readonly object Gate = new object();
        private static Run _run;

        public static event Action Changed;

        public static bool Busy
        {
            get { lock (Gate) return _run != null; }
        }

        public static string CurrentId
        {
            get { lock (Gate) return _run == null ? "" : _run.Result.ActionId; }
        }

        public static string CurrentJobId
        {
            get { lock (Gate) return _run == null ? "" : _run.Result.JobId; }
        }

        public static bool RunAction(string actionId, Dictionary<string, object> args,
                                     Action<string> onLine, Action<ActionRunResult> onDone,
                                     Action<string> onFail, string retryOf = "")
        {
            string busyId;
            lock (Gate) busyId = _run == null ? null : _run.Result.ActionId;
            if (busyId != null)
            {
                if (onFail != null) onFail("已有动作在运行：" + busyId);
                return false;
            }

            string stamp = DateTime.Now.ToString("yyyyMMdd-HHmmss");
            string jobId = "task-" + DateTime.Now.ToString("yyyyMMdd-HHmmss-fff");
            string root = Bridge.Root;
            string logDir = Path.Combine(root, "logs");
            string tempDir = Path.Combine(Path.GetTempPath(), "scm-ui-action-" + stamp + "-" +
                                          Guid.NewGuid().ToString("N").Substring(0, 5));
            var result = new ActionRunResult
            {
                ActionId = actionId,
                JobId = jobId,
                LogPath = Path.Combine(logDir, "gui-" + actionId + "-" + stamp + ".log")
            };

            Run run = null;
            try
            {
                Directory.CreateDirectory(logDir);
                Directory.CreateDirectory(tempDir);

                var native = NativeCore.ActionStart(actionId, args, result.LogPath, jobId, retryOf);
                if (native == null) throw new Exception("Rust 核心（scm_core.dll）未加载，无法执行动作");
                if (!Bridge.Bool(native, "ok", false))
                    throw new Exception(Bridge.Str(native, "message", "Rust 动作执行器启动失败"));

                run = new Run
                {
                    NativeRunId = Bridge.Str(native, "runId"),
                    Result = result,
                    TempDir = tempDir,
                    Start = DateTime.Now
                };
                lock (Gate)
                {
                    if (_run != null)
                    {
                        try { NativeCore.ActionCancel(run.NativeRunId); } catch { }
                        throw new Exception("已有动作在运行：" + _run.Result.ActionId);
                    }
                    _run = run;
                }
            }
            catch (Exception ex)
            {
                try { Directory.Delete(tempDir, true); } catch { }
                if (onFail != null) onFail(ex.Message);
                return false;
            }

            Raise();
            ThreadPool.QueueUserWorkItem(_ => Pump(run, onLine, onDone, onFail));
            return true;
        }

        // 后台线程：轮询 Rust 动作状态 + 增量读日志
        private static void Pump(Run run, Action<string> onLine, Action<ActionRunResult> onDone,
                                 Action<string> onFail)
        {
            if (run == null) return;
            long pos = 0;
            var pending = new StringBuilder();
            string error = "";
            try
            {
                while (true)
                {
                    pos = ReadNewLines(run.Result.LogPath, pos, pending, onLine);
                    var st = NativeCore.ActionStatus(run.NativeRunId);
                    if (st == null)
                    {
                        error = "Rust 动作状态读取失败";
                        break;
                    }
                    if (!Bridge.Bool(st, "running", false))
                    {
                        run.Result.ExitCode = (int)Bridge.Num(st, "exitCode", -1);
                        run.Result.Seconds = Bridge.Num(st, "seconds", (DateTime.Now - run.Start).TotalSeconds);
                        break;
                    }
                    Thread.Sleep(120);
                }
                ReadNewLines(run.Result.LogPath, pos, pending, onLine);
                if (pending.Length > 0) { Emit(onLine, pending.ToString()); pending.Length = 0; }
                if (run.Result.Seconds <= 0)
                    run.Result.Seconds = (DateTime.Now - run.Start).TotalSeconds;
            }
            catch (Exception ex)
            {
                error = ex.Message;
            }
            finally
            {
                lock (Gate) { _run = null; }
                try { Directory.Delete(run.TempDir, true); } catch { }
                Raise();
            }

            if (error.Length > 0)
            {
                if (onFail != null) onFail(error);
                return;
            }
            if (onDone != null) onDone(run.Result);
        }

        // 从上次位置继续读，按行回调；不完整的最后一行留在 pending 里等下一次
        private static long ReadNewLines(string path, long pos, StringBuilder pending, Action<string> onLine)
        {
            if (string.IsNullOrEmpty(path) || !File.Exists(path)) return pos;
            try
            {
                using (var fs = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite))
                {
                    if (fs.Length <= pos) return pos;
                    fs.Position = pos;
                    int take = (int)Math.Min(fs.Length - pos, 4 * 1024 * 1024);
                    var buf = new byte[take];
                    int read = fs.Read(buf, 0, take);
                    if (read <= 0) return pos;
                    pending.Append(Encoding.UTF8.GetString(buf, 0, read));
                    pos += read;
                }
            }
            catch { return pos; }

            string all = pending.ToString();
            int start = 0;
            for (int i = 0; i < all.Length; i++)
            {
                if (all[i] != '\n') continue;
                string line = all.Substring(start, i - start).TrimEnd('\r');
                start = i + 1;
                if (line.Length > 0) Emit(onLine, line);
            }
            pending.Length = 0;
            if (start < all.Length) pending.Append(all.Substring(start));
            return pos;
        }

        private static void Emit(Action<string> onLine, string line)
        {
            if (onLine == null || string.IsNullOrEmpty(line)) return;
            line = line.TrimStart('\uFEFF');
            if (line.Length == 0) return;
            try { onLine(line); } catch { }
        }

        public static void Cancel()
        {
            Run run;
            lock (Gate) run = _run;
            if (run == null) return;
            run.Canceled = true;
            NativeCore.ActionCancel(run.NativeRunId);
        }

        private static void Raise()
        {
            var h = Changed;
            if (h == null) return;
            try { h(); } catch { }
        }
    }
}
