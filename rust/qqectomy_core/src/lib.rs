//! EchoIM Rust 核心 C-ABI FFI 出口（零 codegen 依赖，适配任意 Flutter/Dart 版本）。

pub mod accounts;
pub mod backup;
pub mod crypto;
pub mod email;
pub mod engine;
pub mod models;
pub mod nostr;
pub mod p2p;
pub mod social;
pub mod storage;
pub mod vault;

use crate::engine::EchoEngine;
use serde_json::json;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

static ENGINE: OnceLock<Mutex<Option<EchoEngine>>> = OnceLock::new();

fn slot() -> &'static Mutex<Option<EchoEngine>> {
    ENGINE.get_or_init(|| Mutex::new(None))
}

fn to_c_string(s: String) -> *mut c_char {
    CString::new(s)
        .unwrap_or_else(|_| CString::new(r#"{"ok":false,"error":"nul byte"}"#).unwrap())
        .into_raw()
}

/// 初始化 Rust 内核（打开 SQLite、加载密钥、启动 Nostr Relay 连接池与邮箱低频同步）。
#[no_mangle]
pub extern "C" fn echo_init(data_dir: *const c_char) -> *mut c_char {
    if data_dir.is_null() {
        return to_c_string(json!({"ok": false, "error": "data_dir is null"}).to_string());
    }
    let dir = unsafe { CStr::from_ptr(data_dir) }.to_string_lossy();
    let mut guard = slot().lock().unwrap();
    if guard.is_some() {
        return to_c_string(json!({"ok": true, "data": {"already_initialized": true}}).to_string());
    }
    match EchoEngine::open(Path::new(dir.as_ref())) {
        Ok(eng) => {
            *guard = Some(eng);
            to_c_string(json!({"ok": true, "data": {"initialized": true}}).to_string())
        }
        Err(e) => to_c_string(json!({"ok": false, "error": e}).to_string()),
    }
}

/// 执行一条同步 JSON 命令，返回 JSON 响应字符串（调用方须用 `echo_free_str` 释放）。
#[no_mangle]
pub extern "C" fn echo_command(cmd_json: *const c_char) -> *mut c_char {
    if cmd_json.is_null() {
        return to_c_string(json!({"ok": false, "error": "cmd_json is null"}).to_string());
    }
    let raw = unsafe { CStr::from_ptr(cmd_json) }.to_string_lossy();
    let guard = slot().lock().unwrap();
    let Some(eng) = guard.as_ref() else {
        return to_c_string(json!({"ok": false, "error": "内核尚未初始化"}).to_string());
    };
    let resp = eng.handle_command(raw.as_ref());
    to_c_string(resp.to_string())
}

/// 批量拉取 Rust 内核产生的异步事件数组（JSON 字符串，无事件时返回 `[]`）。
#[no_mangle]
pub extern "C" fn echo_poll_events() -> *mut c_char {
    let guard = slot().lock().unwrap();
    let Some(eng) = guard.as_ref() else {
        return to_c_string("[]".to_string());
    };
    let events = eng.poll_events();
    to_c_string(serde_json::to_string(&events).unwrap_or_else(|_| "[]".to_string()))
}

/// 释放由 `echo_*` 返回的 C 字符串。
#[no_mangle]
pub extern "C" fn echo_free_str(ptr: *mut c_char) {
    if !ptr.is_null() {
        unsafe {
            let _ = CString::from_raw(ptr);
        }
    }
}

/// 优雅关闭连接池与后台任务。
#[no_mangle]
pub extern "C" fn echo_shutdown() {
    let mut guard = slot().lock().unwrap();
    if let Some(eng) = guard.take() {
        eng.shutdown();
    }
}
