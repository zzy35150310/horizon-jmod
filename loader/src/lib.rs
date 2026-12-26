//! Horizon Java 模组加载器（模组 id：`horizon_jmod`）
//!
//! Horizon 的原生模组只能用 Rust 写（启动器在你的电脑上把 Rust 源码编译进游戏）。
//! 这个原生模组自己是个普通的 Rust 模组，但它启动时会：
//!   1. 用系统自带的 `dlopen` / `LoadLibraryW` 打开本机 JDK 的 `libjvm`（Java 虚拟机）；
//!   2. 通过 JNI Invocation API 在游戏进程里启动一个 JVM；
//!   3. 把 `jmods/` 文件夹里所有 `.jar`（用 Java 写的模组）加载进去；
//!   4. 把游戏的钩子（服务器启动、tick、玩家进出、死亡）转发给 Java 模组的 `horizon.jmod.JavaMod` 接口。
//!
//! 设计要点：
//! - 不依赖任何 crates.io 上的包：`dlopen`/`dlsym`、JNI 函数表全部按 JDK `jni.h` 的顺序自己声明；
//! - Java 桥（`horizon.jmod.Bridge/Host/JavaMod`）的字节码由 `tools/gen_bridge_rs.py` 嵌进本文件旁边的
//!   `bridge_classes.rs`，运行时写到 `<jmods>/.horizon-jmod/bridge/` 再加进 JVM classpath；
//! - 所有可能被 Java 调到的 Rust 函数都包了 `catch_unwind`，Rust 的 panic 不会穿过 FFI。

mod bridge_classes;

use std::cell::RefCell;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use mod_api::{
    self, Hooks, PlayerDiedEvent, PlayerLoggedInEvent, PlayerLoggedOutEvent, ServerHost,
    ServerStartedEvent, ServerStoppingEvent, ServerTickEvent, ServerTickPhase, Text,
};

// ---------------------------------------------------------------------------
// JNI 常量（按 JDK include/jni.h 里的函数表顺序写死的下标，JDK 8~25 一致）
// ---------------------------------------------------------------------------

const JNI_VERSION_1_8: c_int = 0x0001_0008;
const JNI_OK: c_int = 0;
const JNI_EDETACHED: c_int = -2;

/// JNINativeInterface_ 里各个函数的下标（前 4 个是 reserved0~3）
const IDX_FIND_CLASS: usize = 6;
const IDX_EXCEPTION_OCCURRED: usize = 15;
const IDX_EXCEPTION_DESCRIBE: usize = 16;
const IDX_EXCEPTION_CLEAR: usize = 17;
const IDX_NEW_GLOBAL_REF: usize = 21;
const IDX_DELETE_LOCAL_REF: usize = 23;
const IDX_GET_STATIC_METHOD_ID: usize = 113;
const IDX_CALL_STATIC_OBJECT_METHOD_A: usize = 116;
const IDX_CALL_STATIC_VOID_METHOD_A: usize = 143;
const IDX_NEW_STRING_UTF: usize = 167;
const IDX_GET_STRING_UTF_CHARS: usize = 169;
const IDX_RELEASE_STRING_UTF_CHARS: usize = 170;
const IDX_REGISTER_NATIVES: usize = 215;

/// JNIInvokeInterface_ 里 JavaVM 的函数下标
const VM_IDX_ATTACH_CURRENT_THREAD: usize = 4;
const VM_IDX_GET_ENV: usize = 6;

/// JNI 的 jvalue 联合体（8 字节）。我们用 u64 数组代替：整数/long 直接放值，对象放指针。
type JValue = u64;

#[repr(C)]
struct JavaVMOption {
    option_string: *mut c_char,
    extra_info: *mut c_void,
}

#[repr(C)]
struct JavaVMInitArgs {
    version: c_int,
    n_options: c_int,
    options: *mut JavaVMOption,
    ignore_unrecognized: u8,
}

#[repr(C)]
struct JNINativeMethod {
    name: *const c_char,
    signature: *const c_char,
    fn_ptr: *mut c_void,
}

// ---------------------------------------------------------------------------
// JNI 函数调用的小封装
// ---------------------------------------------------------------------------

#[inline]
unsafe fn jni_slot(env: *mut c_void, idx: usize) -> *const c_void {
    // env 指向的是一张函数表（JNINativeInterface_），第一项就是函数指针数组的起点
    let table = *(env as *const *const *const c_void);
    unsafe { *table.add(idx) }
}

unsafe fn jni_find_class(env: *mut c_void, name: &CStr) -> usize {
    let f: unsafe extern "C" fn(*mut c_void, *const c_char) -> usize =
        unsafe { std::mem::transmute(jni_slot(env, IDX_FIND_CLASS)) };
    unsafe { f(env, name.as_ptr()) }
}

unsafe fn jni_exception_occurred(env: *mut c_void) -> usize {
    let f: unsafe extern "C" fn(*mut c_void) -> usize =
        unsafe { std::mem::transmute(jni_slot(env, IDX_EXCEPTION_OCCURRED)) };
    unsafe { f(env) }
}

unsafe fn jni_exception_describe(env: *mut c_void) {
    let f: unsafe extern "C" fn(*mut c_void) = unsafe { std::mem::transmute(jni_slot(env, IDX_EXCEPTION_DESCRIBE)) };
    unsafe { f(env) }
}

unsafe fn jni_exception_clear(env: *mut c_void) {
    let f: unsafe extern "C" fn(*mut c_void) = unsafe { std::mem::transmute(jni_slot(env, IDX_EXCEPTION_CLEAR)) };
    unsafe { f(env) }
}

unsafe fn jni_new_global_ref(env: *mut c_void, obj: usize) -> usize {
    let f: unsafe extern "C" fn(*mut c_void, usize) -> usize =
        unsafe { std::mem::transmute(jni_slot(env, IDX_NEW_GLOBAL_REF)) };
    unsafe { f(env, obj) }
}

unsafe fn jni_delete_local_ref(env: *mut c_void, obj: usize) {
    let f: unsafe extern "C" fn(*mut c_void, usize) =
        unsafe { std::mem::transmute(jni_slot(env, IDX_DELETE_LOCAL_REF)) };
    unsafe { f(env, obj) }
}

unsafe fn jni_get_static_method_id(env: *mut c_void, class: usize, name: &CStr, sig: &CStr) -> usize {
    let f: unsafe extern "C" fn(*mut c_void, usize, *const c_char, *const c_char) -> usize =
        unsafe { std::mem::transmute(jni_slot(env, IDX_GET_STATIC_METHOD_ID)) };
    unsafe { f(env, class, name.as_ptr(), sig.as_ptr()) }
}

unsafe fn jni_call_static_object_method_a(env: *mut c_void, class: usize, mid: usize, args: *const JValue) -> usize {
    let f: unsafe extern "C" fn(*mut c_void, usize, usize, *const JValue) -> usize =
        unsafe { std::mem::transmute(jni_slot(env, IDX_CALL_STATIC_OBJECT_METHOD_A)) };
    unsafe { f(env, class, mid, args) }
}

unsafe fn jni_call_static_void_method_a(env: *mut c_void, class: usize, mid: usize, args: *const JValue) {
    let f: unsafe extern "C" fn(*mut c_void, usize, usize, *const JValue) =
        unsafe { std::mem::transmute(jni_slot(env, IDX_CALL_STATIC_VOID_METHOD_A)) };
    unsafe { f(env, class, mid, args) }
}

unsafe fn jni_new_string_utf(env: *mut c_void, utf8: *const c_char) -> usize {
    let f: unsafe extern "C" fn(*mut c_void, *const c_char) -> usize =
        unsafe { std::mem::transmute(jni_slot(env, IDX_NEW_STRING_UTF)) };
    unsafe { f(env, utf8) }
}

unsafe fn jni_get_string_utf_chars(env: *mut c_void, jstr: usize) -> *const c_char {
    let f: unsafe extern "C" fn(*mut c_void, usize, *mut c_void) -> *const c_char =
        unsafe { std::mem::transmute(jni_slot(env, IDX_GET_STRING_UTF_CHARS)) };
    unsafe { f(env, jstr, std::ptr::null_mut()) }
}

unsafe fn jni_release_string_utf_chars(env: *mut c_void, jstr: usize, ptr: *const c_char) {
    let f: unsafe extern "C" fn(*mut c_void, usize, *const c_char) =
        unsafe { std::mem::transmute(jni_slot(env, IDX_RELEASE_STRING_UTF_CHARS)) };
    unsafe { f(env, jstr, ptr) }
}

unsafe fn jni_register_natives(env: *mut c_void, class: usize, methods: *const JNINativeMethod, n: c_int) -> c_int {
    let f: unsafe extern "C" fn(*mut c_void, usize, *const JNINativeMethod, c_int) -> c_int =
        unsafe { std::mem::transmute(jni_slot(env, IDX_REGISTER_NATIVES)) };
    unsafe { f(env, class, methods, n) }
}

/// 把 Java 字符串（jstring）转成 Rust 字符串。
unsafe fn jstring_to_rust(env: *mut c_void, jstr: usize) -> String {
    if jstr == 0 {
        return String::new();
    }
    unsafe {
        let ptr = jni_get_string_utf_chars(env, jstr);
        if ptr.is_null() {
            return String::new();
        }
        let s = CStr::from_ptr(ptr).to_string_lossy().into_owned();
        jni_release_string_utf_chars(env, jstr, ptr);
        s
    }
}

/// 如果 Java 抛了异常，把它打印出来并清掉；返回 true 表示确实有异常。
unsafe fn check_java_exception(env: *mut c_void, what: &str) -> bool {
    unsafe {
        let ex = jni_exception_occurred(env);
        if ex == 0 {
            return false;
        }
        eprintln!("[horizon_jmod][错误] Java 抛出了异常（{what}），堆栈如下：");
        jni_exception_describe(env);
        jni_exception_clear(env);
        jni_delete_local_ref(env, ex);
        true
    }
}

// ---------------------------------------------------------------------------
// 线程局部：当前钩子的 ServerHost（Java 调 host.broadcast / host.tell 时要用）
// ---------------------------------------------------------------------------

type HostPtr = (*mut c_void, *mut c_void);

fn host_to_raw(host: &mut dyn ServerHost) -> HostPtr {
    unsafe { std::mem::transmute::<&mut dyn ServerHost, HostPtr>(host) }
}

unsafe fn host_from_raw(raw: HostPtr) -> &'static mut (dyn ServerHost + 'static) {
    unsafe { std::mem::transmute::<HostPtr, &'static mut (dyn ServerHost + 'static)>(raw) }
}

thread_local! {
    static HOST_CTX: RefCell<Option<HostPtr>> = const { RefCell::new(None) };
}

struct HostScope {
    prev: Option<HostPtr>,
}

impl HostScope {
    fn enter(host: &mut dyn ServerHost) -> Self {
        let raw = host_to_raw(host);
        let prev = HOST_CTX.with(|cell| cell.borrow_mut().replace(raw));
        HostScope { prev }
    }
}

impl Drop for HostScope {
    fn drop(&mut self) {
        let prev = self.prev;
        HOST_CTX.with(|cell| *cell.borrow_mut() = prev);
    }
}

fn with_host<R>(f: impl FnOnce(&mut dyn ServerHost) -> R) -> Option<R> {
    let raw = HOST_CTX.with(|cell| *cell.borrow());
    raw.map(|raw| f(unsafe { host_from_raw(raw) }))
}

// ---------------------------------------------------------------------------
// 暴露给 Java 的三个原生方法：Bridge.nativeLog / nativeBroadcast / nativeTell
// ---------------------------------------------------------------------------

unsafe extern "C" fn jni_native_log(env: *mut c_void, _obj: usize, level: c_int, msg: usize) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let text = unsafe { jstring_to_rust(env, msg) };
        match level {
            2 => eprintln!("[horizon_jmod][Java 错误] {text}"),
            1 => eprintln!("[horizon_jmod][Java 警告] {text}"),
            _ => println!("[horizon_jmod][Java 信息] {text}"),
        }
    }));
}

unsafe extern "C" fn jni_native_broadcast(env: *mut c_void, _obj: usize, msg: usize) -> u8 {
    let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let text = unsafe { jstring_to_rust(env, msg) };
        with_host(|host| host.messages().broadcast(Text::literal(text)).is_ok()).unwrap_or(false)
    }))
    .unwrap_or(false);
    u8::from(ok)
}

unsafe extern "C" fn jni_native_tell(
    env: *mut c_void,
    _obj: usize,
    player_hi: i64,
    player_lo: i64,
    msg: usize,
) -> u8 {
    let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let text = unsafe { jstring_to_rust(env, msg) };
        with_host(|host| {
            let uuid = ((player_hi as u64 as u128) << 64) | (player_lo as u64 as u128);
            match host.player(uuid) {
                Some(player) => player.tell(host, Text::literal(text)).unwrap_or(false),
                None => false,
            }
        })
        .unwrap_or(false)
    }))
    .unwrap_or(false);
    u8::from(ok)
}

// ---------------------------------------------------------------------------
// 系统动态库加载（dlopen / LoadLibraryW）
// ---------------------------------------------------------------------------

#[cfg(unix)]
mod sys {
    use std::ffi::{c_char, c_int, c_void};

    #[cfg_attr(target_os = "linux", link(name = "dl"))]
    unsafe extern "C" {
        pub fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        pub fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        pub fn dlclose(handle: *mut c_void) -> c_int;
        pub fn dlerror() -> *mut c_char;
    }

    #[cfg(target_os = "macos")]
    pub const OPEN_FLAGS: c_int = 0x2 | 0x4;
    #[cfg(not(target_os = "macos"))]
    pub const OPEN_FLAGS: c_int = 0x2 | 0;
}

#[cfg(windows)]
mod sys {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn LoadLibraryW(path: *const u16) -> *mut c_void;
        pub fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
        pub fn FreeLibrary(module: *mut c_void) -> i32;
    }
}

#[cfg(unix)]
fn open_library(path: &Path) -> Result<*mut c_void, String> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = CString::new(path.as_os_str().as_bytes()).map_err(|_| "路径里包含空字符".to_owned())?;
    unsafe {
        sys::dlerror();
        let handle = sys::dlopen(c_path.as_ptr(), sys::OPEN_FLAGS);
        if handle.is_null() {
            let err = sys::dlerror();
            let msg = if err.is_null() {
                "dlopen 失败（没有更多信息）".to_owned()
            } else {
                CStr::from_ptr(err).to_string_lossy().into_owned()
            };
            Err(msg)
        } else {
            Ok(handle)
        }
    }
}

#[cfg(windows)]
fn open_library(path: &Path) -> Result<*mut c_void, String> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let handle = unsafe { sys::LoadLibraryW(wide.as_ptr()) };
    if handle.is_null() {
        Err(format!("LoadLibraryW 失败（错误码 {}）", std::io::Error::last_os_error()))
    } else {
        Ok(handle)
    }
}

#[cfg(unix)]
fn resolve_symbol(handle: *mut c_void, name: &CStr) -> *mut c_void {
    unsafe { sys::dlsym(handle, name.as_ptr()) }
}

#[cfg(windows)]
fn resolve_symbol(handle: *mut c_void, name: &CStr) -> *mut c_void {
    unsafe { sys::GetProcAddress(handle, name.as_ptr().cast::<u8>()) }
}

// ---------------------------------------------------------------------------
// 找 jmods 文件夹和 JDK
// ---------------------------------------------------------------------------

fn log_line(level: &str, text: &str) {
    println!("[horizon_jmod][{level}] {text}");
}

/// 候选的 jmods 文件夹，按优先级排列；实际使用第一个存在的，都不存在就在第一个候选处新建。
fn jmods_dir_candidates() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = std::env::var_os("HORIZON_JMODS_DIR") {
        if !dir.is_empty() {
            dirs.push(PathBuf::from(dir));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd.join("jmods"));
    }
    if let Some(dir) = std::env::var_os("HORIZON_HOME") {
        if !dir.is_empty() {
            dirs.push(PathBuf::from(dir).join("jmods"));
        }
    }
    for key in ["INST_DIR", "INST_MC_DIR"] {
        if let Some(dir) = std::env::var_os(key) {
            if !dir.is_empty() {
                dirs.push(PathBuf::from(dir).join("jmods"));
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            dirs.push(parent.join("jmods"));
        }
    }
    dirs
}

fn find_jmods_dir() -> PathBuf {
    let candidates = jmods_dir_candidates();
    if let Some(found) = candidates.iter().find(|d| d.is_dir()) {
        return found.clone();
    }
    let chosen = candidates.into_iter().next().unwrap_or_else(|| PathBuf::from("jmods"));
    let _ = std::fs::create_dir_all(&chosen);
    chosen
}

fn libjvm_in(home: &Path) -> Option<PathBuf> {
    let candidates = [
        home.join("lib/server/libjvm.dylib"),
        home.join("lib/server/libjvm.so"),
        home.join("bin/server/jvm.dll"),
        home.join("jre/lib/server/libjvm.dylib"),
        home.join("jre/lib/amd64/server/libjvm.so"),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

fn java_home_candidates() -> Vec<PathBuf> {
    let mut homes: Vec<PathBuf> = Vec::new();
    for key in ["HORIZON_JAVA_HOME", "JAVA_HOME"] {
        if let Some(h) = std::env::var_os(key) {
            if !h.is_empty() {
                homes.push(PathBuf::from(h));
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        homes.push(cwd.join("jdk"));
        if let Some(parent) = cwd.parent() {
            homes.push(parent.join("jdk"));
        }
    }
    if let Some(h) = std::env::var_os("HORIZON_HOME") {
        homes.push(PathBuf::from(h).join("jdk"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            homes.push(parent.join("jdk"));
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("/usr/libexec/java_home").output() {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                if !s.is_empty() {
                    homes.push(PathBuf::from(s));
                }
            }
        }
        let mut bases = vec![PathBuf::from("/Library/Java/JavaVirtualMachines")];
        if let Some(home) = std::env::var_os("HOME") {
            bases.push(PathBuf::from(home).join("Library/Java/JavaVirtualMachines"));
        }
        for base in bases {
            if let Ok(rd) = std::fs::read_dir(&base) {
                for entry in rd.flatten() {
                    homes.push(entry.path().join("Contents/Home"));
                }
            }
        }
        for base in ["/opt/homebrew/opt", "/usr/local/opt"] {
            if let Ok(rd) = std::fs::read_dir(base) {
                for entry in rd.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.starts_with("openjdk") {
                        homes.push(entry.path().join("libexec/openjdk.jdk/Contents/Home"));
                    }
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        if let Ok(rd) = std::fs::read_dir("/usr/lib/jvm") {
            for entry in rd.flatten() {
                homes.push(entry.path());
            }
        }
    }

    homes
}

fn find_java_home() -> (Option<PathBuf>, Option<PathBuf>, Vec<String>) {
    let mut tried = Vec::new();
    for home in java_home_candidates() {
        tried.push(home.display().to_string());
        if let Some(lib) = libjvm_in(&home) {
            return (Some(home), Some(lib), tried);
        }
    }
    (None, None, tried)
}

// ---------------------------------------------------------------------------
// 一个已经启动好的 JVM
// ---------------------------------------------------------------------------

struct Jvm {
    vm: usize,
    bridge_cls: usize,
    mid_load_jar: usize,
    mid_server_started: usize,
    mid_server_stopping: usize,
    mid_tick: usize,
    mid_player_join: usize,
    mid_player_leave: usize,
    mid_player_died: usize,
}

// JavaVM 可以在多个线程里用（我们每次用 GetEnv / AttachCurrentThread 拿当前线程的 JNIEnv）。
unsafe impl Send for Jvm {}
unsafe impl Sync for Jvm {}

impl Jvm {
    /// 拿到当前线程的 JNIEnv：已经附着就直接用，没附着就附着上去。
    unsafe fn env(&self) -> Option<*mut c_void> {
        unsafe {
            let vtable = *(self.vm as *const *const *const c_void);
            let get_env: unsafe extern "C" fn(*mut c_void, *mut *mut c_void, c_int) -> c_int =
                std::mem::transmute(*vtable.add(VM_IDX_GET_ENV));
            let mut env: *mut c_void = std::ptr::null_mut();
            let rc = get_env(self.vm as *mut c_void, &mut env, JNI_VERSION_1_8);
            if rc == JNI_OK && !env.is_null() {
                return Some(env);
            }
            if rc == JNI_EDETACHED {
                let attach: unsafe extern "C" fn(*mut c_void, *mut *mut c_void, *mut c_void) -> c_int =
                    std::mem::transmute(*vtable.add(VM_IDX_ATTACH_CURRENT_THREAD));
                let rc = attach(self.vm as *mut c_void, &mut env, std::ptr::null_mut());
                if rc == JNI_OK && !env.is_null() {
                    return Some(env);
                }
            }
            None
        }
    }

    /// 在 JVM 共享堆里建一个 Java 字符串（返回本地引用）。
    unsafe fn new_java_string(&self, env: *mut c_void, text: &str) -> usize {
        let cleaned: Vec<u8> = text.bytes().map(|b| if b == 0 { b' ' } else { b }).collect();
        let c = match CString::new(cleaned) {
            Ok(c) => c,
            Err(_) => return 0,
        };
        unsafe { jni_new_string_utf(env, c.as_ptr()) }
    }

    /// 加载一个 jar：调 Bridge.loadJar(path)，返回 "OK\t名称\t版本" 或 "ERR\t原因"。
    fn load_jar(&self, path: &Path) -> Result<String, String> {
        unsafe {
            let Some(env) = self.env() else {
                return Err("拿不到 JNIEnv（JVM 状态异常）".to_owned());
            };
            let path_text = path.to_string_lossy();
            let jpath = self.new_java_string(env, &path_text);
            if jpath == 0 {
                return Err("创建 Java 字符串失败".to_owned());
            }
            let args = [jpath as JValue];
            let ret = jni_call_static_object_method_a(env, self.bridge_cls, self.mid_load_jar, args.as_ptr());
            jni_delete_local_ref(env, jpath);
            if ret == 0 {
                if check_java_exception(env, "Bridge.loadJar") {
                    return Err("Bridge.loadJar 抛了异常（堆栈见上方）".to_owned());
                }
                return Err("Bridge.loadJar 返回了 null".to_owned());
            }
            let result = jstring_to_rust(env, ret);
            jni_delete_local_ref(env, ret);
            if check_java_exception(env, "Bridge.loadJar") {
                return Err("Bridge.loadJar 结束时抛了异常（堆栈见上方）".to_owned());
            }
            Ok(result)
        }
    }

    fn call_void(&self, mid: usize, args: &[JValue], what: &str) -> bool {
        unsafe {
            let Some(env) = self.env() else {
                eprintln!("[horizon_jmod][错误] {what}：拿不到 JNIEnv");
                return false;
            };
            let ptr = if args.is_empty() { std::ptr::null() } else { args.as_ptr() };
            jni_call_static_void_method_a(env, self.bridge_cls, mid, ptr);
            !check_java_exception(env, what)
        }
    }

    fn call_player_event(&self, mid: usize, hi: u64, lo: u64, text: Option<&str>, what: &str) -> bool {
        unsafe {
            let Some(env) = self.env() else {
                eprintln!("[horizon_jmod][错误] {what}：拿不到 JNIEnv");
                return false;
            };
            let jtext = match text {
                Some(s) => {
                    let j = self.new_java_string(env, s);
                    if j == 0 {
                        return false;
                    }
                    j
                }
                None => 0,
            };
            let args = [hi as JValue, lo as JValue, jtext as JValue];
            jni_call_static_void_method_a(env, self.bridge_cls, mid, args.as_ptr());
            if jtext != 0 {
                jni_delete_local_ref(env, jtext);
            }
            !check_java_exception(env, what)
        }
    }
}

// ---------------------------------------------------------------------------
// 启动 JVM（写桥字节码 → 找 libjvm → JNI_CreateJavaVM → 注册回调、找方法）
// ---------------------------------------------------------------------------

fn start_jvm(jmods_dir: &Path) -> Result<Jvm, String> {
    // 1. 把嵌在 Rust 里的 Java 桥字节码写到 <jmods>/.horizon-jmod/bridge/
    let bridge_root = jmods_dir.join(".horizon-jmod").join("bridge");
    for (rel, data) in bridge_classes::BRIDGE_CLASS_FILES {
        let out = bridge_root.join(rel);
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("建不了文件夹 {}：{e}", parent.display()))?;
        }
        std::fs::write(&out, data).map_err(|e| format!("写不了 {}：{e}", out.display()))?;
    }

    // 2. 找 JDK 和 libjvm
    let (java_home, libjvm, tried) = find_java_home();
    let (Some(java_home), Some(libjvm)) = (java_home, libjvm) else {
        return Err(format!(
            "找不到 Java（libjvm）。试过：{}。请安装 JDK，或者设置环境变量 HORIZON_JAVA_HOME 指向 JDK 目录。",
            tried.join("；")
        ));
    };

    let handle = open_library(&libjvm).map_err(|e| format!("加载 {} 失败：{e}", libjvm.display()))?;
    let sym = resolve_symbol(handle, c"JNI_CreateJavaVM");
    if sym.is_null() {
        return Err(format!("{} 里找不到 JNI_CreateJavaVM", libjvm.display()));
    }
    let create_java_vm: unsafe extern "C" fn(*mut *mut c_void, *mut *mut c_void, *mut c_void) -> c_int =
        unsafe { std::mem::transmute(sym) };

    // 3. JVM 启动参数
    let classpath_opt = format!("-Djava.class.path={}", bridge_root.display());
    let mut option_strings: Vec<CString> = Vec::new();
    for s in [
        classpath_opt.as_str(),
        "-Xmx256m",
        "-Djava.awt.headless=true",
        "-Dfile.encoding=UTF-8",
    ] {
        option_strings.push(CString::new(s).map_err(|_| "JVM 参数里有空字符".to_owned())?);
    }
    if let Ok(extra) = std::env::var("HORIZON_JAVA_OPTS") {
        for part in extra.split_whitespace() {
            if let Ok(c) = CString::new(part) {
                option_strings.push(c);
            }
        }
    }
    let mut vm_options: Vec<JavaVMOption> = option_strings
        .iter()
        .map(|c| JavaVMOption {
            option_string: c.as_ptr() as *mut c_char,
            extra_info: std::ptr::null_mut(),
        })
        .collect();
    let mut init_args = JavaVMInitArgs {
        version: JNI_VERSION_1_8,
        n_options: vm_options.len() as c_int,
        options: vm_options.as_mut_ptr(),
        ignore_unrecognized: 0,
    };

    let mut vm: *mut c_void = std::ptr::null_mut();
    let mut env: *mut c_void = std::ptr::null_mut();
    let rc = unsafe { create_java_vm(&mut vm, &mut env, &mut init_args as *mut JavaVMInitArgs as *mut c_void) };
    if rc != 0 || vm.is_null() || env.is_null() {
        return Err(format!(
            "启动 JVM 失败（JNI_CreateJavaVM 返回 {rc}），JDK：{}",
            java_home.display()
        ));
    }
    log_line("信息", &format!("JVM 已启动（JDK：{}，libjvm：{}）", java_home.display(), libjvm.display()));

    // 4. 找到 Bridge 类、注册三个原生回调、缓存要调用的 Java 方法
    unsafe {
        let local_cls = jni_find_class(env, c"horizon/jmod/Bridge");
        if local_cls == 0 {
            check_java_exception(env, "FindClass horizon/jmod/Bridge");
            return Err("JVM 里找不到 horizon.jmod.Bridge 类（桥字节码没写进去？）".to_owned());
        }

        let natives = [
            JNINativeMethod {
                name: c"nativeLog".as_ptr(),
                signature: c"(ILjava/lang/String;)V".as_ptr(),
                fn_ptr: jni_native_log as *mut c_void,
            },
            JNINativeMethod {
                name: c"nativeBroadcast".as_ptr(),
                signature: c"(Ljava/lang/String;)Z".as_ptr(),
                fn_ptr: jni_native_broadcast as *mut c_void,
            },
            JNINativeMethod {
                name: c"nativeTell".as_ptr(),
                signature: c"(JJLjava/lang/String;)Z".as_ptr(),
                fn_ptr: jni_native_tell as *mut c_void,
            },
        ];
        let reg = jni_register_natives(env, local_cls, natives.as_ptr(), natives.len() as c_int);
        if reg != 0 {
            check_java_exception(env, "RegisterNatives");
            return Err("向 JVM 注册原生回调失败".to_owned());
        }

        let bridge_cls = jni_new_global_ref(env, local_cls);
        jni_delete_local_ref(env, local_cls);
        if bridge_cls == 0 {
            check_java_exception(env, "NewGlobalRef Bridge");
            return Err("保存 Bridge 类引用失败".to_owned());
        }

        let mut lookup = |name: &CStr, sig: &CStr, what: &str| -> Result<usize, String> {
            let mid = jni_get_static_method_id(env, bridge_cls, name, sig);
            if mid == 0 {
                check_java_exception(env, what);
                return Err(format!("JVM 里找不到方法 {what}"));
            }
            Ok(mid)
        };

        let mid_load_jar = lookup(c"loadJar", c"(Ljava/lang/String;)Ljava/lang/String;", "Bridge.loadJar")?;
        let mid_server_started = lookup(c"dispatchServerStarted", c"()V", "Bridge.dispatchServerStarted")?;
        let mid_server_stopping = lookup(c"dispatchServerStopping", c"()V", "Bridge.dispatchServerStopping")?;
        let mid_tick = lookup(c"dispatchTick", c"(J)V", "Bridge.dispatchTick")?;
        let mid_player_join =
            lookup(c"dispatchPlayerJoin", c"(JJLjava/lang/String;)V", "Bridge.dispatchPlayerJoin")?;
        let mid_player_leave =
            lookup(c"dispatchPlayerLeave", c"(JJLjava/lang/String;)V", "Bridge.dispatchPlayerLeave")?;
        let mid_player_died =
            lookup(c"dispatchPlayerDied", c"(JJLjava/lang/String;)V", "Bridge.dispatchPlayerDied")?;

        Ok(Jvm {
            vm: vm as usize,
            bridge_cls,
            mid_load_jar,
            mid_server_started,
            mid_server_stopping,
            mid_tick,
            mid_player_join,
            mid_player_leave,
            mid_player_died,
        })
    }
}

// ---------------------------------------------------------------------------
// 加载器状态：扫描 jmods 文件夹、加载每个 .jar
// ---------------------------------------------------------------------------

struct Loader {
    scanned: bool,
    jvm: Option<Jvm>,
    loaded: usize,
}

static LOADER: OnceLock<Mutex<Loader>> = OnceLock::new();

fn loader() -> &'static Mutex<Loader> {
    LOADER.get_or_init(|| {
        Mutex::new(Loader {
            scanned: false,
            jvm: None,
            loaded: 0,
        })
    })
}

fn is_jar_file(path: &Path) -> bool {
    matches!(path.extension().and_then(|e| e.to_str()), Some(ext) if ext.eq_ignore_ascii_case("jar"))
}

/// 第一次进入服务器钩子时：启动 JVM、扫描并加载 jmods 文件夹，之后不再重复。
fn ensure_scanned(guard: &mut Loader) {
    if guard.scanned {
        return;
    }
    guard.scanned = true;

    match std::env::current_dir() {
        Ok(cwd) => log_line("信息", &format!("游戏工作目录（cwd）：{}", cwd.display())),
        Err(e) => log_line("信息", &format!("读不到游戏工作目录：{e}")),
    }

    let jmods_dir = find_jmods_dir();
    log_line("信息", &format!("Java 模组文件夹：{}", jmods_dir.display()));

    // 先看有没有 jar，没有就不启动 JVM，省内存
    let mut jars: Vec<PathBuf> = match std::fs::read_dir(&jmods_dir) {
        Ok(rd) => rd
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_file() && is_jar_file(p))
            .collect(),
        Err(e) => {
            log_line("错误", &format!("读不了 {}：{e}", jmods_dir.display()));
            return;
        }
    };
    jars.sort();
    if jars.is_empty() {
        log_line(
            "信息",
            "jmods 文件夹里没有 .jar 文件，本次不启动 JVM、不加载任何 Java 模组",
        );
        return;
    }

    match start_jvm(&jmods_dir) {
        Ok(jvm) => guard.jvm = Some(jvm),
        Err(e) => {
            log_line("错误", &format!("启动 JVM 失败：{e}"));
            return;
        }
    }

    let mut loaded = 0usize;
    for jar in &jars {
        let shown = jar.display();
        let Some(jvm) = guard.jvm.as_ref() else { break };
        match jvm.load_jar(jar) {
            Ok(status) => {
                let mut parts = status.split('\t');
                let tag = parts.next().unwrap_or("");
                if tag == "OK" {
                    let name = parts.next().unwrap_or("未命名模组");
                    let version = parts.next().unwrap_or("");
                    if version.is_empty() {
                        log_line("信息", &format!("已加载 Java 模组：{name}（{shown}）"));
                    } else {
                        log_line("信息", &format!("已加载 Java 模组：{name} v{version}（{shown}）"));
                    }
                    loaded += 1;
                } else {
                    let why = parts.next().unwrap_or("未知原因");
                    log_line("错误", &format!("加载 {shown} 失败：{why}"));
                }
            }
            Err(e) => log_line("错误", &format!("加载 {shown} 失败：{e}")),
        }
    }
    guard.loaded = loaded;
    log_line("信息", &format!("Java 模组加载完成，共 {loaded} 个"));
}

// ---------------------------------------------------------------------------
// Horizon 模组钩子：把游戏事件转发给 Java 模组
// ---------------------------------------------------------------------------

fn dispatch_void(what: &str, pick: impl Fn(&Jvm) -> usize, args: &[JValue]) {
    let guard = loader().lock().unwrap_or_else(|e| e.into_inner());
    if guard.loaded == 0 {
        return;
    }
    if let Some(jvm) = guard.jvm.as_ref() {
        jvm.call_void(pick(jvm), args, what);
    }
}

fn dispatch_player(what: &str, pick: impl Fn(&Jvm) -> usize, hi: u64, lo: u64, text: Option<&str>) {
    let guard = loader().lock().unwrap_or_else(|e| e.into_inner());
    if guard.loaded == 0 {
        return;
    }
    if let Some(jvm) = guard.jvm.as_ref() {
        jvm.call_player_event(pick(jvm), hi, lo, text, what);
    }
}

fn uuid_parts(uuid: u128) -> (u64, u64) {
    ((uuid >> 64) as u64, uuid as u64)
}

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    /// 服务器（单人世界或专用服）打开成功：启动 JVM、加载 jmods 里的 jar，再通知 Java 模组。
    fn server_started(&self, host: &mut dyn ServerHost, _event: &mut ServerStartedEvent) {
        let _scope = HostScope::enter(host);
        {
            let mut guard = loader().lock().unwrap_or_else(|e| e.into_inner());
            ensure_scanned(&mut guard);
        }
        dispatch_void("onServerStarted", |j| j.mid_server_started, &[]);
    }

    /// 服务器开始关闭：通知 Java 模组。
    fn server_stopping(&self, host: &mut dyn ServerHost, _event: &mut ServerStoppingEvent) {
        let _scope = HostScope::enter(host);
        dispatch_void("onServerStopping", |j| j.mid_server_stopping, &[]);
    }

    /// 每个服务器 tick 调用一次（只取 tick 开始的那一次，跳过结束阶段）。
    fn server_tick(&self, host: &mut dyn ServerHost, event: &mut ServerTickEvent<'_>) {
        if !matches!(&event.phase, ServerTickPhase::ServerTickStart { .. }) {
            return;
        }
        let tick = event.context.tick.get();
        let _scope = HostScope::enter(host);
        dispatch_void("onTick", |j| j.mid_tick, &[tick as JValue]);
    }

    /// 玩家进入游戏。
    fn player_logged_in(&self, host: &mut dyn ServerHost, event: &mut PlayerLoggedInEvent<'_>) {
        let _scope = HostScope::enter(host);
        let (hi, lo) = uuid_parts(event.player);
        dispatch_player("onPlayerJoin", |j| j.mid_player_join, hi, lo, Some(event.name));
    }

    /// 玩家离开游戏。
    fn player_logged_out(&self, host: &mut dyn ServerHost, event: &mut PlayerLoggedOutEvent<'_>) {
        let _scope = HostScope::enter(host);
        let (hi, lo) = uuid_parts(event.player);
        dispatch_player("onPlayerLeave", |j| j.mid_player_leave, hi, lo, Some(event.name));
    }

    /// 玩家死亡：cause 是死亡原因（可能为 None）。
    fn player_died(&self, host: &mut dyn ServerHost, event: &mut PlayerDiedEvent<'_>) {
        let _scope = HostScope::enter(host);
        let (hi, lo) = uuid_parts(event.player);
        dispatch_player("onPlayerDied", |j| j.mid_player_died, hi, lo, event.cause);
    }
}