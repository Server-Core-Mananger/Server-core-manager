//! Win8+ 才有的 API 动态加载，保证二进制在 Windows Server 2008 R2 上也能加载。

use std::sync::OnceLock;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};

use crate::{from_wide, to_wide};

pub struct Module {
    pub name: &'static str,
    handle: OnceLock<isize>,
}

impl Module {
    pub const fn new(name: &'static str) -> Self {
        Self { name, handle: OnceLock::new() }
    }

    pub fn handle(&self) -> isize {
        *self.handle.get_or_init(|| unsafe {
            let h = GetModuleHandleW(to_wide(self.name).as_ptr());
            if h != 0 {
                return h;
            }
            LoadLibraryW(to_wide(self.name).as_ptr())
        })
    }

    pub unsafe fn sym(&self, name: &str) -> Option<*const ()> {
        let h = self.handle();
        if h == 0 {
            return None;
        }
        let mut bytes: Vec<u8> = name.as_bytes().to_vec();
        bytes.push(0);
        match GetProcAddress(h, bytes.as_ptr()) {
            Some(f) => Some(f as usize as *const ()),
            None => None,
        }
    }
}

/// 把符号转换成类型化的函数指针
pub unsafe fn sym_as<T: Copy>(module: &Module, name: &str) -> Option<T> {
    let p = module.sym(name)?;
    Some(std::mem::transmute_copy::<*const (), T>(&p))
}

/// 常用系统 DLL，按需加载（LoadLibrary 失败也不影响程序启动）
pub static KERNEL32: Module = Module::new("kernel32.dll");
pub static NTDLL: Module = Module::new("ntdll.dll");
pub static ADVAPI32: Module = Module::new("advapi32.dll");
pub static IPHLPAPI: Module = Module::new("iphlpapi.dll");
pub static WEVTAPI: Module = Module::new("wevtapi.dll");
pub static DISMAPI: Module = Module::new("dismapi.dll");
pub static WUA: Module = Module::new("wuapi.dll");
pub static NETAPI32: Module = Module::new("netapi32.dll");
pub static PDH: Module = Module::new("pdh.dll");
pub static PSAPI: Module = Module::new("psapi.dll");

/// 某个函数是否存在
pub fn has_symbol(module: &Module, name: &str) -> bool {
    unsafe { module.sym(name).is_some() }
}

/// 读取模块路径（用于自检输出）
pub fn module_path(module: &Module) -> String {
    let h = module.handle();
    if h == 0 {
        return String::new();
    }
    let mut buf = [0u16; 260];
    let n = unsafe {
        windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW(
            h,
            buf.as_mut_ptr(),
            buf.len() as u32,
        )
    };
    if n == 0 {
        String::new()
    } else {
        from_wide(&buf[..n as usize])
    }
}
