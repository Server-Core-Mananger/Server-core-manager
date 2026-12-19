//! Run-GuiReadySys.ps1 子模块：network
//!
//! 对应 lib\GuiReady.Network.ps1 的：
//!   network-list / network-set / network-adapter / network-dns / network-routes
//!
//! 全部走 Win32 API（IP Helper / DNS API）和系统自带 netsh，不启动 PowerShell。
//! 注意：IP_ADAPTER_ADDRESSES / MIB_IPFORWARD_ROW2 在 windows-sys 0.52 里需要
//! 未启用的 Win32_NetworkManagement_Ndis feature，所以这里按 SDK 布局声明结构，
//! 通过 scm_sys::dynamic 从 iphlpapi.dll / dnsapi.dll 取函数指针（Vista+ 均存在）。

use std::collections::HashSet;
use std::ffi::c_void;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::ctx::{arg_bool, arg_i64, arg_str, now_roundtrip};
use scm_sys::dynamic::{sym_as, Module, IPHLPAPI};
use scm_sys::process::run;
use scm_sys::time::LocalDateTime;
use windows_sys::Win32::Networking::WinSock::{SOCKADDR_INET, SOCKET_ADDRESS};

static DNSAPI: Module = Module::new("dnsapi.dll");

const AF_INET: u16 = 2;
const AF_INET6: u16 = 23;

fn result(mode: &str, data: Value, items: Vec<Value>, err: &str) -> Value {
    json!({
        "Mode": mode,
        "Stamp": now_roundtrip(),
        "Error": err,
        "Data": data,
        "Items": items,
    })
}

fn fail(mode: &str, msg: &str) -> Value {
    result(mode, Value::Null, Vec::new(), msg)
}

pub fn handle(mode: &str, args: &Value, ctx: &crate::ctx::Ctx) -> Option<Value> {
    let r: Result<(Value, Vec<Value>), String> = match mode {
        "network-list" => cmd_network_list(),
        "network-set" => cmd_network_set(args, ctx),
        "network-adapter" => cmd_network_adapter(args),
        "network-dns" => cmd_network_dns(args),
        "network-routes" => cmd_network_routes(args),
        _ => {
            if mode.starts_with("network-") {
                return Some(fail(mode, &format!("unknown mode: {}", mode)));
            }
            return None;
        }
    };
    Some(match r {
        Ok((data, items)) => result(mode, data, items, ""),
        Err(e) => fail(mode, &e),
    })
}

// ---------------------------------------------------------------- IP Helper 布局

/// IP_ADAPTER_UNICAST_ADDRESS_LH（Vista+）
#[repr(C)]
#[derive(Clone, Copy)]
struct IpAdapterUnicast {
    length: u32,
    flags: u32,
    next: *mut IpAdapterUnicast,
    address: SOCKET_ADDRESS,
    prefix_origin: i32,
    suffix_origin: i32,
    dad_state: i32,
    valid_lifetime: u32,
    preferred_lifetime: u32,
    lease_lifetime: u32,
    on_link_prefix_length: u8,
}

/// IP_ADAPTER_DNS_SERVER_ADDRESS_XP / IP_ADAPTER_GATEWAY_ADDRESS_LH 公共前缀
#[repr(C)]
#[derive(Clone, Copy)]
struct IpAdapterAddr {
    length: u32,
    reserved: u32,
    next: *mut IpAdapterAddr,
    address: SOCKET_ADDRESS,
}

/// IP_ADAPTER_ADDRESSES_LH（x64，字段顺序与 SDK iptypes.h 一致）
#[repr(C)]
#[derive(Clone, Copy)]
struct IpAdapterAddresses {
    length: u32,
    if_index: u32,
    next: *mut IpAdapterAddresses,
    adapter_name: *mut u8,
    first_unicast_address: *mut IpAdapterUnicast,
    first_anycast_address: *mut c_void,
    first_multicast_address: *mut c_void,
    first_dns_server_address: *mut IpAdapterAddr,
    dns_suffix: *mut u16,
    description: *mut u16,
    friendly_name: *mut u16,
    physical_address: [u8; 8],
    physical_address_length: u32,
    flags: u32,
    mtu: u32,
    if_type: u32,
    oper_status: i32,
    ipv6_if_index: u32,
    zone_indices: [u32; 16],
    first_prefix: *mut c_void,
    transmit_link_speed: u64,
    receive_link_speed: u64,
    first_wins_server_address: *mut c_void,
    first_gateway_address: *mut IpAdapterAddr,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct IpAddressPrefix {
    prefix: SOCKADDR_INET,
    prefix_length: u8,
}

/// MIB_IPFORWARD_ROW2
#[repr(C)]
#[derive(Clone, Copy)]
struct MibIpforwardRow2 {
    interface_luid: u64,
    interface_index: u32,
    destination_prefix: IpAddressPrefix,
    next_hop: SOCKADDR_INET,
    site_prefix_length: u8,
    valid_lifetime: u32,
    preferred_lifetime: u32,
    metric: u32,
    protocol: i32,
    loopback: u8,
    autoconfigure_address: u8,
    publish: u8,
    immortal: u8,
    age: u32,
    origin: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MibIpforwardTable2 {
    num_entries: u32,
    table: [MibIpforwardRow2; 0],
}

/// MIB_IPINTERFACE_ROW（只用到 metric，但保持完整布局以匹配 SDK）
#[repr(C)]
struct MibIpinterfaceRow {
    family: u16,
    interface_luid: u64,
    interface_index: u32,
    max_reassembly_size: u32,
    interface_identifier: u64,
    min_router_advertisement_interval: u32,
    max_router_advertisement_interval: u32,
    advertising_enabled: u8,
    forwarding_enabled: u8,
    weak_host_send: u8,
    weak_host_receive: u8,
    use_automatic_metric: u8,
    use_neighbor_unreachability_detection: u8,
    managed_address_configuration_supported: u8,
    other_stateful_configuration_supported: u8,
    advertise_default_route: u8,
    router_discovery_behavior: i32,
    dad_transmits: u32,
    base_reachable_time: u32,
    retransmit_time: u32,
    path_mtu_discovery_timeout: u32,
    link_local_address_behavior: i32,
    link_local_address_timeout: u32,
    zone_indices: [u32; 16],
    site_prefix_length: u32,
    metric: u32,
    nl_mtu: u32,
    connected: u8,
    supports_wake_up_patterns: u8,
    supports_neighbor_discovery: u8,
    supports_router_discovery: u8,
    reachable_time: u32,
    transmit_offload: u8,
    receive_offload: u8,
    disable_default_routes: u8,
}

unsafe fn pwstr_to_string(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while len < 32768 && *p.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
}

fn format_ipv6(b: &[u8; 16]) -> String {
    let mut segs = [0u16; 8];
    for i in 0..8 {
        segs[i] = ((b[i * 2] as u16) << 8) | b[i * 2 + 1] as u16;
    }
    let (mut best_start, mut best_len) = (0usize, 0usize);
    let mut i = 0usize;
    while i < 8 {
        if segs[i] == 0 {
            let s = i;
            while i < 8 && segs[i] == 0 {
                i += 1;
            }
            let l = i - s;
            if l > best_len && l >= 2 {
                best_start = s;
                best_len = l;
            }
        } else {
            i += 1;
        }
    }
    let mut out = String::new();
    let mut idx = 0usize;
    while idx < 8 {
        if best_len > 0 && idx == best_start {
            out.push_str("::");
            idx += best_len;
            continue;
        }
        if !out.is_empty() && !out.ends_with(':') {
            out.push(':');
        }
        out.push_str(&format!("{:x}", segs[idx]));
        idx += 1;
    }
    if out.is_empty() {
        out.push_str("::");
    }
    out
}

/// 从 SOCKET_ADDRESS 提取 IPv4 地址字符串（非 IPv4 返回 None）
unsafe fn socket_address_v4(addr: &SOCKET_ADDRESS) -> Option<String> {
    if addr.lpSockaddr.is_null() || addr.iSockaddrLength < 8 {
        return None;
    }
    let p = addr.lpSockaddr as *const u8;
    let fam = *(p as *const u16);
    if fam != AF_INET {
        return None;
    }
    Some(format!(
        "{}.{}.{}.{}",
        *p.add(4),
        *p.add(5),
        *p.add(6),
        *p.add(7)
    ))
}

/// 从 SOCKADDR_INET 提取地址字符串（v4/v6）
unsafe fn sockaddr_inet_string(s: &SOCKADDR_INET) -> Option<String> {
    let p = s as *const SOCKADDR_INET as *const u8;
    let fam = *(p as *const u16);
    if fam == AF_INET {
        Some(format!(
            "{}.{}.{}.{}",
            *p.add(4),
            *p.add(5),
            *p.add(6),
            *p.add(7)
        ))
    } else if fam == AF_INET6 {
        let mut b = [0u8; 16];
        std::ptr::copy_nonoverlapping(p.add(8), b.as_mut_ptr(), 16);
        Some(format_ipv6(&b))
    } else {
        None
    }
}

fn format_link_speed(bps: u64) -> String {
    if bps == 0 {
        return String::new();
    }
    let g = bps as f64 / 1_000_000_000.0;
    if bps >= 1_000_000_000 {
        let r = (g * 10.0).round() / 10.0;
        if (r - r.round()).abs() < 1e-9 {
            format!("{:.0} Gbps", r)
        } else {
            format!("{:.1} Gbps", r)
        }
    } else {
        format!("{:.0} Mbps", bps as f64 / 1_000_000.0)
    }
}

fn oper_status_name(s: i32) -> &'static str {
    match s {
        1 => "Up",
        2 => "Disconnected",
        3 => "Disconnected",
        4 => "Unknown",
        5 => "Dormant",
        6 => "Not Present",
        7 => "Disconnected",
        _ => "Unknown",
    }
}

#[derive(Clone)]
struct AdapterRow {
    name: String,
    description: String,
    if_index: u32,
    ipv6_if_index: u32,
    status: String,
    link_speed: String,
    mac: String,
    ip: String,
    gateway: String,
    dns: String,
    dhcp: String,
}

impl AdapterRow {
    fn to_json(&self) -> Value {
        json!({
            "Name": self.name,
            "Description": self.description,
            "ifIndex": self.if_index,
            "Status": self.status,
            "LinkSpeed": self.link_speed,
            "Mac": self.mac,
            "Ip": self.ip,
            "Gateway": self.gateway,
            "Dns": self.dns,
            "Dhcp": self.dhcp,
        })
    }
}

fn get_adapters() -> Vec<AdapterRow> {
    let mut out = Vec::new();
    unsafe {
        let f: Option<
            unsafe extern "system" fn(u32, u32, *const c_void, *mut IpAdapterAddresses, *mut u32) -> u32,
        > = sym_as(&IPHLPAPI, "GetAdaptersAddresses");
        let f = match f {
            Some(f) => f,
            None => return out,
        };

        // GAA_FLAG_INCLUDE_GATEWAYS (0x80) 让 FirstGatewayAddress 生效；
        // 老系统上若不认这个标志则退回 flags=0。
        let mut flags: u32 = 0x0080;
        let mut size: u32 = 16384;
        let buf: Vec<u64>;
        let ret: u32;
        'outer: loop {
            loop {
                let mut needed = size;
                let mut cur = vec![0u64; (needed as usize + 7) / 8 + 1];
                let r = f(
                    0, // AF_UNSPEC
                    flags,
                    std::ptr::null(),
                    cur.as_mut_ptr() as *mut IpAdapterAddresses,
                    &mut needed,
                );
                if r == 111 {
                    size = needed.max(size * 2);
                    if size > 16 * 1024 * 1024 {
                        return out;
                    }
                    continue;
                }
                if r != 0 && flags != 0 {
                    flags = 0;
                    size = 16384;
                    continue 'outer;
                }
                buf = cur;
                ret = r;
                break 'outer;
            }
        }
        if ret != 0 {
            return out;
        }

        let mut p = buf.as_ptr() as *const IpAdapterAddresses;
        while !p.is_null() {
            let a = &*p;
            if a.if_type != 24 && a.if_type != 131 {
                let name = pwstr_to_string(a.friendly_name);
                let description = pwstr_to_string(a.description);

                let mut ips: Vec<String> = Vec::new();
                let mut u = a.first_unicast_address;
                while !u.is_null() {
                    let ua = &*u;
                    if let Some(ip) = socket_address_v4(&ua.address) {
                        ips.push(format!("{}/{}", ip, ua.on_link_prefix_length));
                    }
                    u = ua.next;
                }

                let mut gws: Vec<String> = Vec::new();
                let mut g = a.first_gateway_address;
                while !g.is_null() {
                    let ga = &*g;
                    if let Some(ip) = socket_address_v4(&ga.address) {
                        gws.push(ip);
                    }
                    g = ga.next;
                }

                let mut dnss: Vec<String> = Vec::new();
                let mut d = a.first_dns_server_address;
                while !d.is_null() {
                    let da = &*d;
                    if let Some(ip) = socket_address_v4(&da.address) {
                        dnss.push(ip);
                    }
                    d = da.next;
                }

                let mut mac_parts: Vec<String> = Vec::new();
                let mac_len = (a.physical_address_length as usize).min(8);
                for i in 0..mac_len {
                    mac_parts.push(format!("{:02X}", a.physical_address[i]));
                }
                let mac = mac_parts.join("-");

                let link_speed = format_link_speed(a.transmit_link_speed.max(a.receive_link_speed));
                let dhcp = if a.flags & 0x0000_0004 != 0 {
                    "Enabled"
                } else {
                    "Disabled"
                };

                out.push(AdapterRow {
                    name,
                    description,
                    if_index: a.if_index,
                    ipv6_if_index: a.ipv6_if_index,
                    status: oper_status_name(a.oper_status).to_string(),
                    link_speed,
                    mac,
                    ip: ips.join(" "),
                    gateway: gws.join(","),
                    dns: dnss.join(","),
                    dhcp: dhcp.to_string(),
                });
            }
            p = a.next;
        }
    }
    out.sort_by_key(|a| a.if_index);
    out
}

struct RouteRow {
    if_index: u32,
    destination: String,
    prefix_len: u8,
    next_hop: String,
    metric: u32,
}

fn get_forward_rows(family: u16) -> Vec<RouteRow> {
    let mut out = Vec::new();
    unsafe {
        let f: Option<unsafe extern "system" fn(u16, *mut *mut MibIpforwardTable2) -> u32> =
            sym_as(&IPHLPAPI, "GetIpForwardTable2");
        let f = match f {
            Some(f) => f,
            None => return out,
        };
        let free: Option<unsafe extern "system" fn(*const c_void) -> u32> =
            sym_as(&IPHLPAPI, "FreeMibTable");

        let mut table: *mut MibIpforwardTable2 = std::ptr::null_mut();
        if f(family, &mut table) != 0 || table.is_null() {
            return out;
        }
        let num = (*table).num_entries as usize;
        let rows_ptr = std::ptr::addr_of!((*table).table) as *const MibIpforwardRow2;
        for i in 0..num {
            let r = &*rows_ptr.add(i);
            let dest = match sockaddr_inet_string(&r.destination_prefix.prefix) {
                Some(v) => v,
                None => continue,
            };
            let next_hop = sockaddr_inet_string(&r.next_hop).unwrap_or_default();
            out.push(RouteRow {
                if_index: r.interface_index,
                destination: dest,
                prefix_len: r.destination_prefix.prefix_length,
                next_hop,
                metric: r.metric,
            });
        }
        if let Some(free) = free {
            free(table as *const c_void);
        }
    }
    out
}

fn interface_metric(if_index: u32) -> u32 {
    unsafe {
        let convert: Option<unsafe extern "system" fn(u32, *mut u64) -> u32> =
            sym_as(&IPHLPAPI, "ConvertInterfaceIndexToLuid");
        let get_entry: Option<unsafe extern "system" fn(*mut MibIpinterfaceRow) -> u32> =
            sym_as(&IPHLPAPI, "GetIpInterfaceEntry");
        let get_entry = match get_entry {
            Some(f) => f,
            None => return 0,
        };
        let mut luid: u64 = 0;
        if let Some(c) = convert {
            if c(if_index, &mut luid) != 0 {
                luid = 0;
            }
        }
        let mut row: MibIpinterfaceRow = std::mem::zeroed();
        row.family = AF_INET;
        row.interface_luid = luid;
        row.interface_index = if_index;
        if get_entry(&mut row) == 0 {
            row.metric
        } else {
            0
        }
    }
}

// ---------------------------------------------------------------- network-list

fn network_status_json() -> Value {
    let adapters = get_adapters();
    let mut routes: Vec<Value> = Vec::new();
    for r in get_forward_rows(AF_INET)
        .into_iter()
        .filter(|r| r.destination == "0.0.0.0" && r.prefix_len == 0)
        .take(10)
    {
        let if_metric = interface_metric(r.if_index);
        routes.push(json!({
            "IfIndex": r.if_index,
            "NextHop": r.next_hop,
            "Metric": r.metric,
            "IfMetric": if_metric,
        }));
    }
    let hostname = std::env::var("COMPUTERNAME").unwrap_or_default();
    json!({
        "Adapters": adapters.iter().map(|a| a.to_json()).collect::<Vec<Value>>(),
        "Routes": routes,
        "Hostname": hostname,
        "DnsCache": 0,
    })
}

fn cmd_network_list() -> Result<(Value, Vec<Value>), String> {
    let adapters = get_adapters();
    let mut routes: Vec<Value> = Vec::new();
    for r in get_forward_rows(AF_INET)
        .into_iter()
        .filter(|r| r.destination == "0.0.0.0" && r.prefix_len == 0)
        .take(10)
    {
        let if_metric = interface_metric(r.if_index);
        routes.push(json!({
            "IfIndex": r.if_index,
            "NextHop": r.next_hop,
            "Metric": r.metric,
            "IfMetric": if_metric,
        }));
    }
    let hostname = std::env::var("COMPUTERNAME").unwrap_or_default();
    let items: Vec<Value> = adapters.iter().map(|a| a.to_json()).collect();
    let data = json!({
        "Hostname": hostname,
        "Routes": routes,
        "Count": items.len(),
    });
    Ok((data, items))
}

// ---------------------------------------------------------------- 写操作（支持 DryRun）

fn prefix_to_mask(prefix: i64) -> String {
    if prefix <= 0 {
        return "0.0.0.0".to_string();
    }
    if prefix >= 32 {
        return "255.255.255.255".to_string();
    }
    let mask: u32 = !0u32 << (32 - prefix as u32);
    std::net::Ipv4Addr::from(mask).to_string()
}

fn netsh(args: &[String], timeout_ms: u64) -> scm_sys::process::CmdOutput {
    let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    run("netsh", &refs, None, timeout_ms)
}

fn save_network_backup(ctx: &crate::ctx::Ctx, tag: &str) -> Result<(), String> {
    let dir = ctx.backup_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let now = LocalDateTime::now();
    let stamp = format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        now.year, now.month, now.day, now.hour, now.minute, now.second
    );
    let file = dir.join(format!("{}-{}.txt", tag, stamp));
    let status = network_status_json();
    let status_text = serde_json::to_string_pretty(&status).unwrap_or_default();
    let netsh_out = run(
        "netsh",
        &["interface", "ipv4", "show", "config"],
        None,
        20000,
    )
    .combined();
    let content = format!(
        "# {}\r\n{}\r\n\r\n{}",
        now_roundtrip(),
        status_text,
        netsh_out
    );
    std::fs::write(&file, content.as_bytes()).map_err(|e| e.to_string())
}

fn find_adapter<'a>(adapters: &'a [AdapterRow], wanted: &str) -> Option<&'a AdapterRow> {
    let w = wanted.to_lowercase();
    adapters.iter().find(|a| {
        a.name.to_lowercase() == w || a.if_index.to_string() == wanted.trim()
    })
}

fn cmd_network_set(
    args: &Value,
    ctx: &crate::ctx::Ctx,
) -> Result<(Value, Vec<Value>), String> {
    let adapter_arg = arg_str(args, "Adapter", "");
    let dhcp = arg_bool(args, "Dhcp", false);
    let ip = arg_str(args, "Ip", "").trim().to_string();
    let prefix = arg_i64(args, "PrefixLength", 24);
    let gateway = arg_str(args, "Gateway", "").trim().to_string();
    let dns_raw = arg_str(args, "Dns", "");
    let dry_run = arg_bool(args, "DryRun", false);

    let adapters = get_adapters();
    let a = find_adapter(&adapters, &adapter_arg)
        .cloned()
        .ok_or_else(|| format!("找不到网卡：{}", adapter_arg))?;
    let before: Vec<Value> = adapters
        .iter()
        .filter(|x| x.if_index == a.if_index)
        .map(|x| x.to_json())
        .collect();
    let dns_list: Vec<String> = dns_raw
        .split(|c: char| c == ';' || c == ',' || c.is_whitespace())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect();

    if dry_run {
        if !dhcp && ip.is_empty() {
            return Err("静态地址模式下 Ip 不能为空".to_string());
        }
        let data = json!({
            "Adapter": a.name,
            "Planned": true,
            "Before": before,
        });
        return Ok((data, Vec::new()));
    }

    save_network_backup(ctx, &format!("network-{}", a.name))?;

    if dhcp {
        let out = netsh(
            &[
                "interface".into(),
                "ipv4".into(),
                "set".into(),
                "address".into(),
                format!("name={}", a.name),
                "source=dhcp".into(),
            ],
            30000,
        );
        if !out.ok() {
            return Err(format!(
                "netsh 设置 DHCP 失败，退出码 {}",
                out.code
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "未知".to_string())
            ));
        }
        let _ = netsh(
            &[
                "interface".into(),
                "ipv4".into(),
                "set".into(),
                "dns".into(),
                format!("name={}", a.name),
                "source=dhcp".into(),
            ],
            30000,
        );
    } else {
        if ip.is_empty() {
            return Err("静态地址模式下 Ip 不能为空".to_string());
        }
        let mask = prefix_to_mask(prefix);
        let gateway_arg = if gateway.is_empty() {
            "gateway=none".to_string()
        } else {
            format!("gateway={}", gateway)
        };
        let out = netsh(
            &[
                "interface".into(),
                "ipv4".into(),
                "set".into(),
                "address".into(),
                format!("name={}", a.name),
                "source=static".into(),
                format!("address={}", ip),
                format!("mask={}", mask),
                gateway_arg,
            ],
            30000,
        );
        if !out.ok() {
            return Err(format!(
                "netsh 设置地址失败，退出码 {}",
                out.code
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "未知".to_string())
            ));
        }
        if !dns_list.is_empty() {
            let _ = netsh(
                &[
                    "interface".into(),
                    "ipv4".into(),
                    "set".into(),
                    "dns".into(),
                    format!("name={}", a.name),
                    "source=static".into(),
                    format!("address={}", dns_list[0]),
                    "register=primary".into(),
                ],
                30000,
            );
            for i in 1..dns_list.len() {
                let _ = netsh(
                    &[
                        "interface".into(),
                        "ipv4".into(),
                        "add".into(),
                        "dns".into(),
                        format!("name={}", a.name),
                        format!("address={}", dns_list[i]),
                        format!("index={}", i + 1),
                    ],
                    30000,
                );
            }
        }
    }

    std::thread::sleep(Duration::from_millis(800));
    let after_adapters = get_adapters();
    let after: Vec<Value> = after_adapters
        .iter()
        .filter(|x| x.if_index == a.if_index)
        .map(|x| x.to_json())
        .collect();
    let data = json!({
        "Adapter": a.name,
        "Before": before,
        "After": after,
    });
    Ok((data, Vec::new()))
}

fn cmd_network_adapter(args: &Value) -> Result<(Value, Vec<Value>), String> {
    let adapter_arg = arg_str(args, "Adapter", "");
    let action = arg_str(args, "Action", "restart");
    let dry_run = arg_bool(args, "DryRun", false);

    if action != "enable" && action != "disable" && action != "restart" {
        return Err(format!(
            "无法验证参数“Action”的参数“{}”。请指定以下参数之一，然后重试该命令：enable, disable, restart。",
            action
        ));
    }

    let adapters = get_adapters();
    let a = find_adapter(&adapters, &adapter_arg)
        .cloned()
        .ok_or_else(|| format!("找不到网卡：{}", adapter_arg))?;

    if dry_run {
        return Ok((json!({ "Ok": true }), Vec::new()));
    }

    let set_state = |state: &str| -> scm_sys::process::CmdOutput {
        netsh(
            &[
                "interface".into(),
                "set".into(),
                "interface".into(),
                format!("name={}", a.name),
                format!("admin={}", state),
            ],
            30000,
        )
    };

    let out = match action.as_str() {
        "enable" => set_state("enabled"),
        "disable" => set_state("disabled"),
        _ => {
            let _ = set_state("disabled");
            std::thread::sleep(Duration::from_secs(2));
            set_state("enabled")
        }
    };
    if !out.ok() {
        return Err(format!(
            "netsh 修改网卡状态失败，退出码 {}",
            out.code
                .map(|c| c.to_string())
                .unwrap_or_else(|| "未知".to_string())
        ));
    }
    std::thread::sleep(Duration::from_millis(800));
    Ok((json!({ "Ok": true }), Vec::new()))
}

// ---------------------------------------------------------------- network-dns

fn dns_type_name(t: u16) -> String {
    match t {
        1 => "A".to_string(),
        2 => "NS".to_string(),
        5 => "CNAME".to_string(),
        6 => "SOA".to_string(),
        12 => "PTR".to_string(),
        13 => "HINFO".to_string(),
        15 => "MX".to_string(),
        16 => "TXT".to_string(),
        28 => "AAAA".to_string(),
        33 => "SRV".to_string(),
        35 => "NAPTR".to_string(),
        257 => "CAA".to_string(),
        other => format!("TYPE{}", other),
    }
}

/// DNS_RECORDW 的公共前缀（Data 联合区这里放大到 64 字节，只按类型读前部）
#[repr(C)]
struct DnsRecordW {
    next: *mut DnsRecordW,
    name: *mut u16,
    w_type: u16,
    w_data_length: u16,
    flags: u32,
    ttl: u32,
    reserved: u32,
    data: [u8; 64],
}

unsafe fn data_pwstr(rec: &DnsRecordW, off: usize) -> String {
    if off + 8 > rec.data.len() {
        return String::new();
    }
    let ptr = *(rec.data.as_ptr().add(off) as *const *const u16);
    pwstr_to_string(ptr)
}

unsafe fn parse_dns_record(rec: &DnsRecordW, owner: &str, server: &str) -> Option<Value> {
    let t = rec.w_type;
    let value = match t {
        1 => {
            if rec.data.len() < 4 {
                return None;
            }
            format!(
                "{}.{}.{}.{}",
                rec.data[0], rec.data[1], rec.data[2], rec.data[3]
            )
        }
        28 => {
            let mut b = [0u8; 16];
            b.copy_from_slice(&rec.data[..16]);
            format_ipv6(&b)
        }
        2 | 5 | 12 => data_pwstr(rec, 0),
        6 => {
            let primary = data_pwstr(rec, 0);
            let admin = data_pwstr(rec, 8);
            if admin.is_empty() {
                primary
            } else {
                format!("{} {}", primary, admin)
            }
        }
        15 => {
            // DNS_MX_DATA { WORD wPreference; PWSTR pNameExchange; }
            let pref = u16::from_le_bytes([rec.data[0], rec.data[1]]);
            let host = data_pwstr(rec, 8);
            if host.is_empty() {
                String::new()
            } else {
                format!("{} {}", pref, host)
            }
        }
        16 => {
            // DNS_TXT_DATA { DWORD dwStringCount; PWSTR pStringArray[]; }
            let count = u32::from_le_bytes([rec.data[0], rec.data[1], rec.data[2], rec.data[3]]) as usize;
            let mut parts: Vec<String> = Vec::new();
            for i in 0..count.min(64) {
                let ptr = *(rec.data.as_ptr().add(8 + i * 8) as *const *const u16);
                parts.push(pwstr_to_string(ptr));
            }
            parts.join(" ")
        }
        33 => {
            // DNS_SRV_DATA { WORD wPriority; WORD wWeight; WORD wPort; PWSTR pNameTarget; }
            let port = u16::from_le_bytes([rec.data[4], rec.data[5]]);
            let target = data_pwstr(rec, 8);
            if target.is_empty() {
                String::new()
            } else {
                format!("{} {}", port, target)
            }
        }
        _ => return None,
    };
    Some(json!({
        "Name": owner,
        "Type": dns_type_name(t),
        "Value": value,
        "Ttl": rec.ttl,
        "Server": server,
    }))
}

fn dns_via_dnsapi(name: &str) -> Result<Vec<Value>, String> {
    unsafe {
        let query: Option<
            unsafe extern "system" fn(
                *const u16,
                u16,
                u32,
                *mut c_void,
                *mut *mut c_void,
                *mut *mut c_void,
            ) -> i32,
        > = sym_as(&DNSAPI, "DnsQuery_W");
        let free: Option<unsafe extern "system" fn(*mut c_void, i32)> =
            sym_as(&DNSAPI, "DnsRecordListFree");
        let query = query.ok_or_else(|| "DnsQuery_W 不可用".to_string())?;

        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let mut rows: Vec<Value> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut last_err: i32 = 0;
        let mut any_ok = false;

        for qtype in [1u16, 28u16] {
            let mut list: *mut c_void = std::ptr::null_mut();
            let status = query(
                wide.as_ptr(),
                qtype,
                0,
                std::ptr::null_mut(),
                &mut list,
                std::ptr::null_mut(),
            );
            if status != 0 {
                if last_err == 0 {
                    last_err = status;
                }
                continue;
            }
            any_ok = true;
            let mut rec = list as *const DnsRecordW;
            while !rec.is_null() {
                let r = &*rec;
                let owner = {
                    let n = pwstr_to_string(r.name);
                    if n.is_empty() {
                        name.to_string()
                    } else {
                        n
                    }
                };
                if let Some(v) = parse_dns_record(r, &owner, "") {
                    let key = format!(
                        "{}|{}|{}",
                        v["Type"].as_str().unwrap_or(""),
                        v["Value"].as_str().unwrap_or(""),
                        v["Ttl"]
                    );
                    if seen.insert(key) {
                        rows.push(v);
                    }
                }
                rec = r.next;
            }
            if let Some(free) = free {
                if !list.is_null() {
                    free(list, 1); // DnsFreeRecordList
                }
            }
        }

        if rows.is_empty() {
            if last_err != 0 {
                let msg = scm_sys::format_error(last_err as u32);
                let msg = if msg.is_empty() {
                    format!("DnsQuery 失败（错误码 {}）", last_err)
                } else {
                    msg
                };
                return Err(msg);
            }
            return Err(format!(
                "没有解析到记录（{}）",
                if any_ok { "无数据" } else { "查询失败" }
            ));
        }
        Ok(rows)
    }
}

fn dns_via_nslookup(name: &str, server: &str) -> Result<Vec<Value>, String> {
    let out = run("nslookup", &[name, server], None, 30000);
    let combined = out.combined();
    let re = regex::Regex::new(r"\b([0-9]{1,3}(\.[0-9]{1,3}){3})\b").unwrap();
    let mut seen: HashSet<String> = HashSet::new();
    let mut rows: Vec<Value> = Vec::new();
    for line in combined.lines() {
        for cap in re.captures_iter(line) {
            let ip = cap.get(1).map(|m| m.as_str()).unwrap_or("").to_string();
            if ip.is_empty() || ip == server || ip == "127.0.0.1" {
                continue;
            }
            if seen.insert(ip.clone()) {
                rows.push(json!({
                    "Name": name,
                    "Type": "A",
                    "Value": ip,
                    "Ttl": 0,
                    "Server": server,
                }));
            }
        }
    }
    if rows.is_empty() {
        let text = combined.split_whitespace().collect::<Vec<&str>>().join(" ");
        return Err(format!("nslookup 没有返回地址（{}）", text));
    }
    Ok(rows)
}

fn cmd_network_dns(args: &Value) -> Result<(Value, Vec<Value>), String> {
    let name = arg_str(args, "Name", "").trim().to_string();
    let server = arg_str(args, "Server", "").trim().to_string();
    let sw = Instant::now();
    if name.is_empty() {
        return Err("解析失败：Name 不能为空".to_string());
    }
    let items = if !server.is_empty() {
        dns_via_nslookup(&name, &server)
    } else {
        dns_via_dnsapi(&name)
    }
    .map_err(|e| format!("解析失败：{}", e))?;
    let ms = sw.elapsed().as_millis() as i64;
    let data = json!({
        "Ms": ms,
        "Count": items.len(),
    });
    Ok((data, items))
}

// ---------------------------------------------------------------- network-routes

fn cmd_network_routes(args: &Value) -> Result<(Value, Vec<Value>), String> {
    let max = arg_i64(args, "Max", 60);
    let adapters = get_adapters();

    let mut rows = get_forward_rows(AF_INET);
    rows.extend(get_forward_rows(AF_INET6));

    let mut pairs: Vec<(String, Value)> = rows
        .into_iter()
        .map(|r| {
            let iface = adapters
                .iter()
                .find(|a| a.if_index == r.if_index || a.ipv6_if_index == r.if_index)
                .map(|a| a.name.clone())
                .unwrap_or_default();
            let dest = format!("{}/{}", r.destination, r.prefix_len);
            let v = json!({
                "Destination": dest.clone(),
                "NextHop": r.next_hop,
                "Interface": iface,
                "Metric": r.metric,
            });
            (dest, v)
        })
        .collect();

    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    let mut items: Vec<Value> = pairs.into_iter().map(|(_, v)| v).collect();
    if max >= 0 {
        let m = max as usize;
        if items.len() > m {
            items.truncate(m);
        }
    }
    let count = items.len();
    Ok((json!({ "Count": count }), items))
}
