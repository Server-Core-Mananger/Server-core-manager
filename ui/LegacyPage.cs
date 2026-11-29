using System;
using System.Collections.Generic;
using System.Windows.Forms;

namespace ScmUi
{
    // ============================================================
    // 老版本工具箱：2012 R2 / 2008 R2 也能用的功能。
    // 读走 gui\Run-GuiReadyLegacy.ps1，写走动作层（legacy-* 动作）。
    // 后端只用 WMI / netsh / reg / sc / tzutil / bcdedit / powercfg，
    // 不依赖 App Compatibility FOD、NetAdapter 之类 2019+ 才齐的东西。
    // 页面默认不显示：设置里打开「显示老版本工具箱」才出现在侧栏。
    // ============================================================
    internal sealed class LegacyPage : SysPage
    {
        private Dictionary<string, object> _quick;

        protected override string RunnerScript { get { return @"gui\Run-GuiReadyLegacy.ps1"; } }

        public LegacyPage()
            : base("legacy", "老版本工具箱",
                   "2012 R2 / 2008 R2 也能用：快速配置、运行库与补丁、资产清单、系统调优；全部走 WMI / netsh / 注册表，不依赖 2019+ 模块。",
                   "tool")
        {
            AddTab("quick", "快速配置", 96);
            AddTab("prereq", "运行库与补丁", 116);
            AddTab("asset", "系统信息", 88);
            AddTab("tune", "系统调优", 88);

            // ---- 快速配置
            AddBtn("quick", "改计算机名", ButtonKind.Primary, 100, ChangeHostname);
            AddBtn("quick", "设置时区", ButtonKind.Normal, 88, ChangeTimeZone);
            AddBtn("quick", "远程桌面", ButtonKind.Normal, 88, ConfigureRdp);
            AddBtn("quick", "WinRM", ButtonKind.Normal, 76, ConfigureWinRm);
            AddBtn("quick", "放行端口", ButtonKind.Normal, 88, OpenPort);
            AddBtn("quick", "设置 IP / DNS", ButtonKind.Normal, 112, ConfigureIp);
            AddBtn("quick", "自动更新", ButtonKind.Normal, 88, ConfigureAutoUpdate);
            AddBtn("quick", "刷新", ButtonKind.Ghost, 72, () => Load());

            // ---- 运行库与补丁
            AddBtn("prereq", "安装 .NET 4.8", ButtonKind.Primary, 112,
                   () => InstallPrereq(1, ".NET Framework 4.8"));
            AddBtn("prereq", "安装 WMF 5.1", ButtonKind.Normal, 112,
                   () => InstallPrereq(2, "WMF 5.1（PowerShell 5.1）"));
            AddBtn("prereq", "安装 VC++", ButtonKind.Normal, 100,
                   () => InstallPrereq(3, "VC++ 2015-2019 运行库"));
            AddBtn("prereq", "刷新", ButtonKind.Ghost, 72, () => Load());

            // ---- 系统信息
            AddBtn("asset", "刷新（重新采集）", ButtonKind.Primary, 130, () => Load());

            // ---- 系统调优
            AddBtn("tune", "修改选中项", ButtonKind.Primary, 108, ChangeTune);
            AddBtn("tune", "刷新", ButtonKind.Ghost, 72, () => Load());

            SetView("quick");
        }

        // ---------------------------------------------------------- 表格
        protected override void BuildColumns()
        {
            if (ViewKey == "asset")
            {
                AddCol("类别", 110);
                AddCol("项目", 300);
                AddCol("值", 560);
                return;
            }
            if (ViewKey == "tune")
            {
                AddCol("调优项", 240);
                AddCol("当前值", 380);
                AddCol("说明", 420);
                return;
            }
            AddCol("项目", 200);
            AddCol("值", 380);
            AddCol("说明", 440);
        }

        protected override string[] Cells(Dictionary<string, object> d)
        {
            if (ViewKey == "asset")
                return new[] { Bridge.Str(d, "Group"), Bridge.Str(d, "Item"), Bridge.Str(d, "Value") };
            return new[] { Bridge.Str(d, "Item"), Bridge.Str(d, "Value"), Bridge.Str(d, "Hint") };
        }

        protected override void Load()
        {
            RunList(ViewKey, null, 180000);
        }

        protected override void OnLoaded(Dictionary<string, object> data)
        {
            if (ViewKey == "quick") _quick = data;
        }

        protected override void ApplyState(Dictionary<string, object> data)
        {
            if (ViewKey == "quick")
            {
                string pc = Bridge.Str(data, "Computer", "本机");
                bool pending = Bridge.Bool(data, "Pending");
                bool rdp = Bridge.Bool(data, "Rdp");
                string sum = pc + " · 远程桌面" + (rdp ? "已允许" : "已禁止");
                if (pending) sum += " · 有挂起的重启";
                SetSum(sum, pending ? "Warn" : (rdp ? "Success" : "Neutral"));
                return;
            }
            if (ViewKey == "prereq")
            {
                string dn = Bridge.Str(data, "DotNetText", "未知");
                double rel = Bridge.Num(data, "DotNetRelease");
                SetSum(dn + " · PowerShell " + Bridge.Str(data, "PowerShell", "?"),
                       rel >= 528040 ? "Success" : "Warn");
                return;
            }
            if (ViewKey == "asset")
            {
                SetSum(Items.Count + " 项资产 · 可导出 CSV", "Info");
                return;
            }
            SetSum(Items.Count + " 项可调优 · 选中后点「修改选中项」", "Info");
        }

        // ---------------------------------------------------------- 小工具
        private static Dictionary<string, object> Arg(string key, object value)
        {
            return new Dictionary<string, object> { { key, value } };
        }

        private string ValueOf(string item)
        {
            foreach (var it in Items)
                if (Bridge.Str(it, "Item") == item) return Bridge.Str(it, "Value");
            return "";
        }

        // ---------------------------------------------------------- 快速配置
        private void ChangeHostname()
        {
            string cur = ValueOf("计算机名");
            var v = Dialogs.Prompt(FindForm(), "修改计算机名",
                "当前：" + (cur.Length == 0 ? "未知" : cur) + "\n\n改完必须重启才生效；域环境里改名要确认账号仍有权限。",
                new List<PromptField>
                {
                    new PromptField("新计算机名", cur, false, "1–15 位字母、数字或连字符")
                }, "应用");
            if (v == null) return;
            string name = v[0].Trim();
            if (name.Length == 0) { Log("[WARN] 计算机名不能为空"); return; }
            if (!Dialogs.Confirm(FindForm(), "确认改名",
                "把计算机名改成「" + name + "」？重启后生效。", "改名")) return;
            RunAction("legacy-hostname", Arg("Name", name), "修改计算机名");
        }

        private void ChangeTimeZone()
        {
            string cur = ValueOf("时区");
            var v = Dialogs.Prompt(FindForm(), "设置时区",
                "当前：" + (cur.Length == 0 ? "未知" : cur) + "\n\n填时区 Id，例如 China Standard Time。可用 tzutil /l 列出全部。",
                new List<PromptField>
                {
                    new PromptField("时区 Id", cur, false, "例如 China Standard Time")
                }, "应用");
            if (v == null) return;
            string zone = v[0].Trim();
            if (zone.Length == 0) { Log("[WARN] 时区 Id 不能为空"); return; }
            RunAction("legacy-timezone", Arg("Zone", zone), "设置时区");
        }

        private void ConfigureRdp()
        {
            bool enabled = ValueOf("远程桌面").Contains("已允许");
            bool nla = ValueOf("RDP 网络级身份验证").Contains("已强制");
            string port = ValueOf("RDP 端口");
            if (port.Length == 0) port = "3389";

            var v = Dialogs.Prompt(FindForm(), "远程桌面",
                "三项会一起写入 Terminal Server 注册表。如果你正在用远程连接，改错端口会立刻断线 —— 请确认还有其它入口。",
                new List<PromptField>
                {
                    new PromptField("允许远程连接", "", new List<string> { "允许", "禁止" }, enabled ? 0 : 1),
                    new PromptField("网络级身份验证（NLA）", "",
                                    new List<string> { "强制（更安全）", "不强制（兼容老客户端）" }, nla ? 0 : 1),
                    new PromptField("RDP 端口", port, false, "改端口后工具会自动放行新端口")
                }, "应用");
            if (v == null) return;

            int p;
            if (!int.TryParse(v[2].Trim(), out p) || p < 1 || p > 65535) p = 3389;
            var args = new Dictionary<string, object>
            {
                { "Enable", v[0].StartsWith("允许") ? 1 : 2 },
                { "Nla", v[1].StartsWith("强制") ? 1 : 2 },
                { "Port", p.ToString() }
            };
            RunAction("legacy-rdp", args, "设置远程桌面");
        }

        private void ConfigureWinRm()
        {
            var v = Dialogs.Prompt(FindForm(), "WinRM（远程 PowerShell）",
                "启用会：服务设为自启 → 启动服务 → 执行 winrm quickconfig（建监听器与防火墙规则）。\n禁用会：停止服务并设为禁用。",
                new List<PromptField>
                {
                    new PromptField("操作", "", new List<string> { "启用并自助配置", "停止并禁用" }, 0)
                }, "执行");
            if (v == null) return;
            RunAction("legacy-winrm", Arg("Enable", v[0].StartsWith("启用") ? 1 : 2), "配置 WinRM");
        }

        private void OpenPort()
        {
            var v = Dialogs.Prompt(FindForm(), "防火墙放行端口",
                "只加入站放行（netsh advfirewall）。规则名固定，重复执行会覆盖同一条规则，不会越堆越多。",
                new List<PromptField>
                {
                    new PromptField("规则名（留空自动生成）", "", false, "例如 SCM-Web"),
                    new PromptField("端口", "", false, "例如 80,443"),
                    new PromptField("协议", "", new List<string> { "TCP", "UDP" }, 0)
                }, "放行");
            if (v == null) return;
            string port = v[1].Trim();
            if (port.Length == 0) { Log("[WARN] 端口不能为空"); return; }
            var args = new Dictionary<string, object>
            {
                { "Name", v[0].Trim() },
                { "Port", port },
                { "Protocol", v[2] == "UDP" ? 2 : 1 }
            };
            RunAction("legacy-fw-port", args, "放行端口");
        }

        private void ConfigureIp()
        {
            var q = _quick;
            string adapter = q == null ? "" : Bridge.Str(q, "Adapter");
            if (adapter.Length == 0)
            {
                Log("[WARN] 没读到已启用的网卡，先刷新一次");
                return;
            }
            string ip = q == null ? "" : Bridge.Str(q, "IpAddress");
            string gw = q == null ? "" : Bridge.Str(q, "Gateway");
            string dns = q == null ? "" : Bridge.Str(q, "Dns");

            var v = Dialogs.Prompt(FindForm(), "设置 IP / DNS",
                "改的是「" + adapter + "」。远程操作请确认改错了还能进来 —— 工具会先把当前网络配置备份到 backup\\。",
                new List<PromptField>
                {
                    new PromptField("网卡", adapter),
                    new PromptField("IP 地址", ip),
                    new PromptField("子网前缀长度（24 = 255.255.255.0）", "24"),
                    new PromptField("默认网关（可空）", gw),
                    new PromptField("DNS（逗号分隔，可空）", dns)
                }, "应用");
            if (v == null) return;
            if (v[1].Trim().Length == 0) { Log("[WARN] IP 地址不能为空"); return; }
            int prefix;
            if (!int.TryParse(v[2].Trim(), out prefix) || prefix < 1 || prefix > 32) prefix = 24;
            var args = new Dictionary<string, object>
            {
                { "Adapter", v[0].Trim() },
                { "Dhcp", false },
                { "Ip", v[1].Trim() },
                { "PrefixLength", prefix },
                { "Gateway", v[3].Trim() },
                { "Dns", v[4].Trim() }
            };
            RunAction("net-set-ip", args, "设置 IP / DNS");
        }

        private void ConfigureAutoUpdate()
        {
            var v = Dialogs.Prompt(FindForm(), "自动更新策略",
                "当前：" + ValueOf("自动更新") + "\n\n服务器通常选「自动下载，手动安装」，避免半夜自己重启。",
                new List<PromptField>
                {
                    new PromptField("策略", "", new List<string>
                    {
                        "自动下载并安装", "自动下载，手动安装", "仅通知，由管理员安装", "关闭自动更新"
                    }, 0)
                }, "应用");
            if (v == null) return;
            int mode = 1;
            if (v[0].StartsWith("自动下载，")) mode = 2;
            else if (v[0].StartsWith("仅通知")) mode = 3;
            else if (v[0].StartsWith("关闭")) mode = 4;
            RunAction("update-auto", Arg("Mode", mode), "设置自动更新");
        }

        // ---------------------------------------------------------- 运行库
        private void InstallPrereq(int component, string label)
        {
            if (!Dialogs.Confirm(FindForm(), "安装 " + label,
                "将从微软官方源下载并静默安装 " + label + "。\n\n安装过程可能持续几分钟，装完可能需要重启；期间请不要关闭工具。", "开始安装"))
                return;
            RunAction("legacy-prereq", Arg("Component", component), "安装 " + label);
        }

        // ---------------------------------------------------------- 系统调优
        private void ChangeTune()
        {
            var it = NeedSelected();
            if (it == null) return;

            string key = Bridge.Str(it, "Key");
            string cur = Bridge.Str(it, "Value");
            string name = Bridge.Str(it, "Item");
            string[] labels;
            string[] values;
            int sel = 0;

            switch (key)
            {
                case "uac":
                    labels = new[] { "启用 UAC", "禁用 UAC" }; values = new[] { "on", "off" };
                    if (cur.Contains("已禁用")) sel = 1;
                    break;
                case "dep":
                    labels = new[] { "开启 DEP（OptIn，默认）", "关闭 DEP（AlwaysOff）" }; values = new[] { "on", "off" };
                    if (cur.Contains("AlwaysOff")) sel = 1;
                    break;
                case "hibernate":
                    labels = new[] { "启用休眠", "关闭休眠" }; values = new[] { "on", "off" };
                    if (cur.Contains("已关闭")) sel = 1;
                    break;
                case "pagefile":
                    labels = new[] { "交回系统自动管理", "禁用页面文件" }; values = new[] { "auto", "off" };
                    if (cur.Contains("已禁用")) sel = 1;
                    break;
                case "power":
                    labels = new[] { "高性能", "平衡", "节能" }; values = new[] { "high", "balanced", "saver" };
                    if (cur.Contains("平衡")) sel = 1;
                    else if (cur.Contains("节能")) sel = 2;
                    break;
                case "timesync":
                    labels = new[] { "启用并立即同步", "停止并设为手动" }; values = new[] { "on", "off" };
                    break;
                case "ipv6":
                    labels = new[] { "启用 IPv6", "全部禁用 IPv6" }; values = new[] { "on", "off" };
                    if (cur.Contains("已禁用")) sel = 1;
                    break;
                default:
                    Log("[WARN] 这一项暂不支持从界面修改：" + name);
                    return;
            }

            var v = Dialogs.Prompt(FindForm(), "修改：" + name,
                "当前：" + cur + "\n\n" + Bridge.Str(it, "Hint", "") +
                (key == "dep" || key == "uac" || key == "ipv6" ? "\n改完需要重启。" : ""),
                new List<PromptField>
                {
                    new PromptField("目标值", "", new List<string>(labels), sel)
                }, "应用");
            if (v == null) return;

            int idx = TuneIndex(key);
            int pick = Array.IndexOf(labels, v[0]);
            if (pick < 0) pick = 0;
            string chosen = values[pick];

            var args = new Dictionary<string, object>
            {
                { "Item", idx },
                { "Value", chosen }
            };
            RunAction("legacy-tune", args, "修改 " + name);
        }

        // legacy-tune 动作里 Item 是 1–7 的序号，顺序与后端一致
        private static int TuneIndex(string key)
        {
            switch (key)
            {
                case "uac": return 1;
                case "dep": return 2;
                case "hibernate": return 3;
                case "pagefile": return 4;
                case "power": return 5;
                case "timesync": return 6;
                case "ipv6": return 7;
                default: return 1;
            }
        }
    }
}
