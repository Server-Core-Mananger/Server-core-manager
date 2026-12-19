//! Run-GuiReadySys.ps1：系统管理 runner（更新/网络/账户/服务/防火墙/存储/计划任务/角色工具/通知）

pub mod accounts;
pub mod firewall;
pub mod network;
pub mod notify;
pub mod roletools;
pub mod services;
pub mod storage;
pub mod systasks;
pub mod update;

use serde_json::Value;

pub fn handle(mode: &str, args: &Value, ctx: &crate::ctx::Ctx) -> Option<Value> {
    for h in [
        services::handle as fn(&str, &Value, &crate::ctx::Ctx) -> Option<Value>,
        accounts::handle,
        network::handle,
        update::handle,
        firewall::handle,
        storage::handle,
        systasks::handle,
        roletools::handle,
        notify::handle,
    ] {
        if let Some(v) = h(mode, args, ctx) {
            return Some(v);
        }
    }
    None
}
