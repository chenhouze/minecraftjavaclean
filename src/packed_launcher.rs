//! 打包版启动器运行时（「打包单文件 MC」生成的 exe）。
//!
//! 启动流程：
//! 1. 读取 exe 尾部的清单与归档；
//! 2. 首次运行（目标目录里还没有游戏文件）时把内嵌内容解压到 exe 同级的**原目录名**文件夹
//!    （例如 `.minecraft`），之后每次都直接用这个目录；
//! 3. 用内嵌的 java25 直接启动游戏（玩家名 = exe 文件名）；
//! 4. 全程在终端里显示状态与游戏日志。

use crate::launch_script::{self, LaunchOptions};
use crate::packer::{Manifest, MAGIC, MANIFEST_VERSION};
use crate::path_resolver::resolve_mc_paths;
use crate::term_ui::{self, Snapshot};
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zip::ZipArchive;

const TAIL_LEN: u64 = 24;
const LOG_CAP: usize = 4000;
/// 启动步骤总数（版本/java/玩家名之外的那几行状态）。
const STEPS: usize = 6;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// exe 尾部负载。
#[derive(Debug, Clone)]
pub struct Payload {
    pub exe: PathBuf,
    pub manifest: Manifest,
    pub archive_offset: u64,
    pub archive_len: u64,
}

/// 读取 exe 尾部负载；不是打包产物时返回 `None`。
pub fn read_payload(exe: &Path) -> Option<Payload> {
    let mut f = File::open(exe).ok()?;
    let len = f.metadata().ok()?.len();
    if len <= TAIL_LEN {
        return None;
    }
    f.seek(SeekFrom::End(-(TAIL_LEN as i64))).ok()?;
    let mut tail = [0u8; 24];
    f.read_exact(&mut tail).ok()?;
    if &tail[0..8] != MAGIC {
        return None;
    }
    let archive_len = u64::from_le_bytes(tail[8..16].try_into().ok()?);
    let manifest_len = u64::from_le_bytes(tail[16..24].try_into().ok()?);
    if archive_len == 0 || manifest_len == 0 || manifest_len > 4 * 1024 * 1024 {
        return None;
    }
    if archive_len
        .checked_add(manifest_len)?
        .checked_add(TAIL_LEN)?
        > len
    {
        return None;
    }
    let manifest_start = len - TAIL_LEN - manifest_len;
    f.seek(SeekFrom::Start(manifest_start)).ok()?;
    let mut buf = vec![0u8; manifest_len as usize];
    f.read_exact(&mut buf).ok()?;
    let manifest: Manifest = serde_json::from_slice(&buf).ok()?;
    if manifest.v != MANIFEST_VERSION || manifest.versions.is_empty() {
        return None;
    }
    Some(Payload {
        exe: exe.to_path_buf(),
        manifest,
        archive_offset: manifest_start - archive_len,
        archive_len,
    })
}

/// 当前进程若以打包产物身份运行，返回其负载。
pub fn current_payload() -> Option<Payload> {
    let exe = std::env::current_exe().ok()?;
    read_payload(&exe)
}

fn safe_rel(name: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in name.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.contains(':') || part.contains('\\') {
            return None;
        }
        out.push(part);
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

/// 把内嵌归档解压到数据目录。
///
/// `progress(已写入字节, 总字节, 当前归档内路径)`。
pub fn extract(
    payload: &Payload,
    data_dir: &Path,
    progress: &mut dyn FnMut(u64, u64, &str),
) -> Result<(), String> {
    fs::create_dir_all(data_dir)
        .map_err(|e| format!("无法创建数据目录 {}：{e}", data_dir.display()))?;
    let f = File::open(&payload.exe)
        .map_err(|e| format!("无法读取 {}：{e}", payload.exe.display()))?;
    // 归档里的偏移是相对 exe 文件开头的绝对偏移（`zip` 写入时按输出文件实际位置计数），
    // 所以直接读整个 exe 即可；内嵌的 jar 自身也是 zip，靠清单里的条目数校验确保
    // 读到的是外层归档而不是某个内嵌 jar。
    let mut zip = ZipArchive::new(f).map_err(|e| format!("内嵌数据已损坏：{e}"))?;
    // 归档里还有空目录条目，条目总数要按「文件」数核对
    let mut file_entries = 0u64;
    for i in 0..zip.len() {
        if let Ok(entry) = zip.by_index(i) {
            if !entry.is_dir() {
                file_entries += 1;
            }
        }
    }
    if file_entries != payload.manifest.file_count {
        return Err(format!(
            "内嵌数据已损坏：条目数 {file_entries} 与清单记录 {} 不一致。",
            payload.manifest.file_count
        ));
    }
    let total = payload.manifest.total_bytes;
    let mut done = 0u64;
    for i in 0..zip.len() {
        let mut entry = zip
            .by_index(i)
            .map_err(|e| format!("内嵌数据已损坏：{e}"))?;
        if entry.is_dir() {
            // 空目录也要建出来，保证与原文件夹一致
            if let Some(rel) = safe_rel(entry.name().trim_end_matches('/')) {
                fs::create_dir_all(data_dir.join(&rel))
                    .map_err(|e| format!("无法创建目录 {}：{e}", rel.display()))?;
            }
            continue;
        }
        let name = entry.name().to_string();
        let Some(rel) = safe_rel(&name) else {
            continue;
        };
        let out = data_dir.join(&rel);
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("无法创建目录 {}：{e}", parent.display()))?;
        }
        let file =
            File::create(&out).map_err(|e| format!("无法写入 {}：{e}", out.display()))?;
        let mut writer = std::io::BufWriter::with_capacity(256 * 1024, file);
        let copied = std::io::copy(&mut entry, &mut writer)
            .map_err(|e| format!("无法写入 {}：{e}", out.display()))?;
        writer
            .flush()
            .map_err(|e| format!("无法写入 {}：{e}", out.display()))?;
        done += copied;
        progress(done, total, &name);
    }
    Ok(())
}

/// 玩家名取 exe 文件名；含非法字符时规范化并返回 `true`。
fn sanitize_player_name(raw: &str) -> (String, bool) {
    let t = raw.trim();
    let valid = (3..=16).contains(&t.len())
        && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if valid {
        return (t.to_string(), false);
    }
    let mut s: String = t
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    s.truncate(16);
    while s.len() < 3 {
        s.push('_');
    }
    (s, true)
}

fn version_arg() -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    for (i, a) in args.iter().enumerate() {
        if a == "--version" {
            return args.get(i + 1).cloned().filter(|v| !v.trim().is_empty());
        }
        if let Some(v) = a.strip_prefix("--version=") {
            if !v.trim().is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// 清单里的解压目录名只保留最后一级，避免被写成路径。
fn clean_dir_name(name: &str) -> String {
    let t = name.trim().trim_end_matches(['/', '\\']);
    let last = t.rsplit(['/', '\\']).next().unwrap_or("").trim();
    let bad = last.is_empty() || last == "." || last == "..";
    if bad {
        ".minecraft".to_string()
    } else {
        last.to_string()
    }
}

// ---------------------------------------------------------------- 界面状态

struct UiState {
    version: String,
    java: String,
    player: String,
    percent: f64,
    step: usize,
    step_name: String,
    logs: VecDeque<String>,
    data_dir: PathBuf,
    /// 游戏已退出（或启动失败）。
    finished: bool,
    exit_code: Option<i32>,
}

/// 一个正在运行的游戏进程。
struct Run {
    child: Child,
    /// 该实例自己的 natives 解压目录，进程退出后清理。
    natives: Option<PathBuf>,
}

/// 多实例选择框。
struct Picker {
    items: Vec<String>,
    selected: usize,
    /// 用户选中的实例（`None` 表示还在等）。
    chosen: Option<String>,
    /// 渲染后的列表行 → 选项序号（供鼠标点击）。
    rows: Vec<(usize, usize)>,
}

struct Shared {
    ui: Mutex<UiState>,
    dirty: AtomicBool,
    quit: AtomicBool,
    runs: Mutex<Vec<Run>>,
    pick: Mutex<Option<Picker>>,
}

impl Shared {
    fn new(version: String, player: String, data_dir: PathBuf) -> Shared {
        Shared {
            ui: Mutex::new(UiState {
                version,
                java: "检测中…".to_string(),
                player,
                percent: 0.0,
                step: 1,
                step_name: "读取内嵌数据".to_string(),
                logs: VecDeque::new(),
                data_dir,
                finished: false,
                exit_code: None,
            }),
            dirty: AtomicBool::new(true),
            quit: AtomicBool::new(false),
            runs: Mutex::new(Vec::new()),
            pick: Mutex::new(None),
        }
    }
}

fn touch(shared: &Shared) {
    shared.dirty.store(true, Ordering::SeqCst);
}

fn log(shared: &Shared, line: impl Into<String>) {
    let mut ui = shared.ui.lock().unwrap();
    if ui.logs.len() >= LOG_CAP {
        ui.logs.pop_front();
    }
    ui.logs.push_back(line.into());
    drop(ui);
    touch(shared);
}

fn set_step(shared: &Shared, step: usize, name: &str, sub: f64) {
    let mut ui = shared.ui.lock().unwrap();
    ui.step = step.min(STEPS);
    ui.step_name = name.to_string();
    let sub = sub.clamp(0.0, 1.0);
    ui.percent = (((step.saturating_sub(1)) as f64 + sub) / STEPS as f64 * 100.0)
        .clamp(0.0, 100.0);
    drop(ui);
    touch(shared);
}

fn set_java(shared: &Shared, java: String) {
    shared.ui.lock().unwrap().java = java;
    touch(shared);
}

// ---------------------------------------------------------------- 启动流程

fn flow(
    shared: Arc<Shared>,
    payload: Payload,
    version_override: Option<String>,
    interactive: bool,
) {
    if let Err(e) = flow_inner(&shared, &payload, version_override, interactive) {
        log(&shared, format!("[错误] {e}"));
        if interactive {
            log(&shared, "[启动器] 按回车或 Ctrl+C 关闭终端");
        }
        let mut ui = shared.ui.lock().unwrap();
        ui.step_name = "启动失败".to_string();
        ui.finished = true;
        ui.exit_code = Some(1);
        drop(ui);
        touch(&shared);
    }
}

fn flow_inner(
    shared: &Arc<Shared>,
    payload: &Payload,
    version_override: Option<String>,
    interactive: bool,
) -> Result<(), String> {
    let exe_dir = payload
        .exe
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "无法定位 exe 所在目录。".to_string())?;
    let dir_name = clean_dir_name(&payload.manifest.data_dir);
    let data_dir = exe_dir.join(&dir_name);
    let stem = payload
        .exe
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Player");
    let (player, renamed) = sanitize_player_name(stem);

    let version = version_override
        .clone()
        .unwrap_or_else(|| payload.manifest.default_version.clone());
    if !payload.manifest.versions.contains(&version) {
        return Err(format!(
            "版本 {version} 不在已内嵌的版本中（可选：{}）。",
            payload.manifest.versions.join("、")
        ));
    }

    {
        let mut ui = shared.ui.lock().unwrap();
        ui.version = version.clone();
        ui.player = player.clone();
        ui.data_dir = data_dir.clone();
        ui.percent = 0.0;
    }
    set_step(shared, 1, "读取内嵌数据", 1.0);
    log(
        shared,
        format!("[启动器] 版本 {version}，玩家名 {player}，游戏目录 {}", data_dir.display()),
    );
    if renamed {
        log(
            shared,
            format!("[提示] exe 名称含非法字符或长度不符，玩家名已规范为 {player}"),
        );
    }
    log(
        shared,
        format!(
            "[启动器] 可选版本：{}（命令行 --version <版本名> 可指定）",
            payload.manifest.versions.join("、")
        ),
    );

    // 1) 检查游戏文件；没有才解压
    set_step(shared, 2, "检查游戏文件", 0.0);
    // 只检查游戏文件本身，不在游戏目录里留任何标记文件
    let version_json = data_dir
        .join("versions")
        .join(&version)
        .join(format!("{version}.json"));
    let ready = version_json.is_file();
    set_step(shared, 2, "检查游戏文件", 1.0);
    if ready {
        log(shared, "[启动器] 已检测到游戏文件，跳过解压");
        set_step(shared, 3, "解压游戏文件（已跳过）", 1.0);
    } else {
        set_step(shared, 3, "解压游戏文件", 0.0);
        log(shared, "[启动器] 首次运行：正在解压内嵌的游戏文件…");
        let mut last = Instant::now();
        let mut progress = |done: u64, total: u64, _name: &str| {
            let f = if total > 0 {
                (done as f64 / total as f64).clamp(0.0, 1.0)
            } else {
                1.0
            };
            if f >= 1.0 || last.elapsed() >= Duration::from_millis(120) {
                last = Instant::now();
                set_step(shared, 3, "解压游戏文件", f);
            }
        };
        extract(payload, &data_dir, &mut progress)?;
        log(shared, "[启动器] 游戏文件解压完成");
        set_step(shared, 3, "解压游戏文件", 1.0);
    }

    // 2) 多实例：弹出选择框，让玩家挑要启动的实例
    let version = if version_override.is_some() {
        version
    } else {
        let items = instance_list(&data_dir, &payload.manifest.versions);
        if items.len() > 1 && interactive {
            pick_instance(shared, &items)?
        } else {
            version
        }
    };
    {
        let mut ui = shared.ui.lock().unwrap();
        ui.version = version.clone();
    }
    log(shared, format!("[启动器] 使用实例：{version}"));

    // 3) Java 运行时
    set_step(shared, 4, "检测 Java 运行时", 0.0);
    let java_exe = data_dir.join(&payload.manifest.java);
    if !java_exe.is_file() {
        return Err(format!("内嵌的 Java 不存在：{}", java_exe.display()));
    }
    let java_ver = java_version(&java_exe);
    set_java(shared, java_ver.clone());
    log(
        shared,
        format!("[启动器] java {java_ver}（{}）", payload.manifest.java),
    );
    set_step(shared, 4, "检测 Java 运行时", 1.0);

    // 4) 启动 java，管道接管日志
    set_step(shared, 5, "准备启动参数", 0.0);
    set_step(shared, 6, "启动 Java 进程", 0.0);
    start_instance(shared, &data_dir, &java_exe, &player, &version)?;
    set_step(shared, 6, "游戏运行中", 1.0);

    // 5) 等游戏退出
    let exit_code = wait_instances(shared);
    log(
        shared,
        format!("[启动器] 游戏进程已退出，退出码 {exit_code}（按回车或 Ctrl+C 关闭终端）"),
    );
    {
        let mut ui = shared.ui.lock().unwrap();
        ui.step = STEPS;
        ui.step_name = "游戏已退出".to_string();
        ui.percent = 100.0;
        ui.finished = true;
        ui.exit_code = Some(exit_code);
    }
    touch(shared);
    Ok(())
}

/// 可启动的实例列表（按清单顺序，缺失的目录跳过）。
fn instance_list(data_dir: &Path, declared: &[String]) -> Vec<String> {
    let versions_dir = data_dir.join("versions");
    let mut list: Vec<String> = declared
        .iter()
        .filter(|v| versions_dir.join(v.as_str()).is_dir())
        .cloned()
        .collect();
    if list.is_empty() {
        list = declared.to_vec();
    }
    list
}

/// 版本目录里有玩家数据就说明它是隔离实例。
fn version_isolated(data_dir: &Path, version: &str) -> bool {
    const MARKERS: &[&str] = &[
        "mods",
        "config",
        "saves",
        "resourcepacks",
        "shaderpacks",
        "options.txt",
        "servers.dat",
        "usercache.json",
    ];
    let dir = data_dir.join("versions").join(version);
    MARKERS.iter().any(|name| dir.join(name).exists())
}

/// 多实例时等玩家在终端里选一个。
fn pick_instance(shared: &Arc<Shared>, items: &[String]) -> Result<String, String> {
    log(
        shared,
        format!("[启动器] 检测到 {} 个实例，请在下面选择要启动的", items.len()),
    );
    {
        let mut g = shared.pick.lock().unwrap();
        *g = Some(Picker {
            items: items.to_vec(),
            selected: 0,
            chosen: None,
            rows: Vec::new(),
        });
    }
    touch(shared);

    loop {
        if shared.quit.load(Ordering::SeqCst) {
            *shared.pick.lock().unwrap() = None;
            return Err("已取消选择。".to_string());
        }
        let chosen = {
            let mut g = shared.pick.lock().unwrap();
            match g.as_mut() {
                Some(p) => p.chosen.take(),
                None => None,
            }
        };
        if let Some(v) = chosen {
            *shared.pick.lock().unwrap() = None;
            touch(shared);
            log(shared, format!("[启动器] 已选择实例：{v}"));
            return Ok(v);
        }
        std::thread::sleep(Duration::from_millis(60));
    }
}

/// 按版本隔离状态启动游戏实例；返回 PID。
fn start_instance(
    shared: &Arc<Shared>,
    data_dir: &Path,
    java_exe: &Path,
    player: &str,
    version: &str,
) -> Result<u32, String> {
    let isolated = version_isolated(data_dir, version);
    let paths = resolve_mc_paths(data_dir, isolated.then_some(version), None);
    if isolated {
        log(
            shared,
            format!("[启动器] 版本隔离：游戏目录 {}", paths.instance_dir.display()),
        );
    }
    let opts = LaunchOptions {
        java_path: java_exe.display().to_string(),
        username: player.to_string(),
        max_memory: "auto".to_string(),
        ..LaunchOptions::default()
    };
    let plan = launch_script::build_plan(&paths, version, &opts)?;
    if !plan.offline_ready {
        return Err(format!("无法离线启动：{}", plan.offline_blockers.join("；")));
    }
    let resolved = fs::canonicalize(&plan.java_command)
        .unwrap_or_else(|_| PathBuf::from(&plan.java_command));
    let wanted = fs::canonicalize(java_exe).unwrap_or_else(|_| java_exe.to_path_buf());
    if !resolved
        .to_string_lossy()
        .eq_ignore_ascii_case(&wanted.to_string_lossy())
    {
        return Err(format!(
            "内嵌的 Java 不满足该版本的 Java 要求（解析结果：{}）。",
            plan.java_command
        ));
    }

    let natives_dir = if plan.native_jars.is_empty() {
        None
    } else {
        let dir = std::env::temp_dir().join(format!(
            "mcpack-natives-{}-{}",
            std::process::id(),
            running_count(shared) + 1
        ));
        let _ = fs::remove_dir_all(&dir);
        launch_script::extract_native_jars(&plan.native_jars, &dir)?;
        Some(dir)
    };
    let cmd = launch_script::build_command(&plan, &opts, natives_dir.as_deref());
    for w in &cmd.warnings {
        log(shared, format!("[提示] {w}"));
    }

    let mut command = Command::new(&cmd.java);
    command
        .args(&cmd.args)
        .current_dir(&cmd.game_dir)
        .env("CLASSPATH", &cmd.classpath)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("无法启动 java（{}）：{e}", cmd.java))?;
    let pid = child.id();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    shared.runs.lock().unwrap().push(Run {
        child,
        natives: natives_dir,
    });
    log(
        shared,
        format!("[启动器] 已启动 Java 进程（PID {pid}，{version}）"),
    );

    for stream in [stdout.map(StreamKind::Out), stderr.map(StreamKind::Err)] {
        let Some(stream) = stream else { continue };
        let s = shared.clone();
        std::thread::spawn(move || match stream {
            StreamKind::Out(out) => {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    log(&s, line);
                }
            }
            StreamKind::Err(err) => {
                for line in BufReader::new(err).lines().map_while(Result::ok) {
                    log(&s, line);
                }
            }
        });
    }
    Ok(pid)
}

/// 同步等所有实例退出；返回最后拿到的退出码。
fn wait_instances(shared: &Arc<Shared>) -> i32 {
    let mut last = 0;
    loop {
        if shared.quit.load(Ordering::SeqCst) {
            return last;
        }
        if let Some(code) = reap_all(shared) {
            last = code;
        }
        if running_count(shared) == 0 {
            return last;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
}

enum StreamKind {
    Out(std::process::ChildStdout),
    Err(std::process::ChildStderr),
}

/// 回收已退出的实例；返回最后拿到的退出码。
fn reap_all(shared: &Shared) -> Option<i32> {
    let mut g = match shared.runs.lock() {
        Ok(g) => g,
        Err(_) => return None,
    };
    let mut last = None;
    let mut i = 0;
    while i < g.len() {
        let done = match g[i].child.try_wait() {
            Ok(Some(status)) => Some(status.code().unwrap_or(-1)),
            Ok(None) => None,
            Err(_) => Some(-1),
        };
        match done {
            Some(code) => {
                let run = g.remove(i);
                if let Some(dir) = run.natives {
                    let _ = fs::remove_dir_all(dir);
                }
                last = Some(code);
            }
            None => i += 1,
        }
    }
    last
}

fn running_count(shared: &Shared) -> usize {
    shared.runs.lock().map(|g| g.len()).unwrap_or(0)
}

fn kill_all(shared: &Shared) {
    if let Ok(mut g) = shared.runs.lock() {
        for run in g.iter_mut() {
            let _ = run.child.kill();
        }
        g.clear();
    }
}

/// 读 `java25/release` 里的版本号；没有就现场问一次 java。
fn java_version(java: &Path) -> String {
    if let Some(home) = java.parent().and_then(|p| p.parent()) {
        if let Ok(text) = fs::read_to_string(home.join("release")) {
            for line in text.lines() {
                if let Some(v) = line.strip_prefix("JAVA_VERSION=") {
                    let v = v.trim().trim_matches('"').trim().to_string();
                    if !v.is_empty() {
                        return v;
                    }
                }
            }
        }
    }
    let mut command = Command::new(java);
    command.arg("-version").stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let out = command.output();
    if let Ok(out) = out {
        let mut text = String::from_utf8_lossy(&out.stderr).into_owned();
        text.push_str(&String::from_utf8_lossy(&out.stdout));
        if let Some(rest) = text.split("version \"").nth(1) {
            if let Some(v) = rest.split('"').next() {
                let v = v.trim();
                if !v.is_empty() {
                    return v.to_string();
                }
            }
        }
    }
    "未知".to_string()
}

// ---------------------------------------------------------------- 终端事件处理

enum Action {
    None,
    Quit,
}

/// 处理一个终端事件；返回要在锁外执行的动作。
fn on_event(shared: &Shared, event: term_ui::UiEvent) -> Action {
    if let Some(action) = picker_event(shared, &event) {
        return action;
    }
    match event {
        term_ui::UiEvent::CtrlC => Action::Quit,
        term_ui::UiEvent::Enter | term_ui::UiEvent::Escape => {
            if shared.ui.lock().unwrap().finished {
                Action::Quit
            } else {
                Action::None
            }
        }
        term_ui::UiEvent::Resize(..) => {
            touch(shared);
            Action::None
        }
        _ => Action::None,
    }
}

/// 选择框激活时优先接管事件；没激活返回 `None`。
fn picker_event(shared: &Shared, event: &term_ui::UiEvent) -> Option<Action> {
    let mut g = match shared.pick.lock() {
        Ok(g) => g,
        Err(_) => return None,
    };
    let p = g.as_mut()?;
    match event {
        term_ui::UiEvent::Up => {
            p.selected = if p.selected == 0 {
                p.items.len().saturating_sub(1)
            } else {
                p.selected - 1
            };
        }
        term_ui::UiEvent::Down => {
            if !p.items.is_empty() {
                p.selected = (p.selected + 1) % p.items.len();
            }
        }
        term_ui::UiEvent::Enter => {
            if let Some(v) = p.items.get(p.selected) {
                p.chosen = Some(v.clone());
            }
        }
        term_ui::UiEvent::Click(row) => {
            let hit = p.rows.iter().find(|(r, _)| r == row).map(|(_, i)| *i);
            if let Some(idx) = hit {
                p.selected = idx;
                if let Some(v) = p.items.get(idx) {
                    p.chosen = Some(v.clone());
                }
            }
        }
        term_ui::UiEvent::CtrlC => return Some(Action::Quit),
        _ => {}
    }
    drop(g);
    touch(shared);
    Some(Action::None)
}

fn run_action(shared: &Arc<Shared>, action: Action) {
    match action {
        Action::None => {}
        Action::Quit => {
            shared.quit.store(true, Ordering::SeqCst);
            kill_all(shared);
        }
    }
}

// ---------------------------------------------------------------- 入口

/// 以打包版启动器身份运行（不会返回）。
pub fn run_app() -> ! {
    let Some(payload) = current_payload() else {
        eprintln!("未找到内嵌的游戏数据。");
        std::process::exit(1);
    };
    let version_override = version_arg();
    let version = version_override
        .clone()
        .unwrap_or_else(|| payload.manifest.default_version.clone());
    let stem = payload
        .exe
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Player");
    let (player, _) = sanitize_player_name(stem);
    let exe_dir = payload
        .exe
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let data_dir = exe_dir.join(clean_dir_name(&payload.manifest.data_dir));
    let shared = Arc::new(Shared::new(version, player, data_dir));

    #[cfg(windows)]
    {
        if let Some(con) = crate::term_ui::Console::attach() {
            ui_loop(
                con,
                shared.clone(),
                payload.clone(),
                version_override.clone(),
            );
        }
    }

    // 没有可用的控制台：直接跑流程，游戏退出后跟着退出。
    let s = shared.clone();
    flow(s, payload, version_override, false);
    let code = shared.ui.lock().unwrap().exit_code.unwrap_or(0);
    std::process::exit(code);
}

#[cfg(windows)]
fn ui_loop(
    mut con: crate::term_ui::Console,
    shared: Arc<Shared>,
    payload: Payload,
    version: Option<String>,
) -> ! {
    con.enter();
    {
        let flow_shared = shared.clone();
        std::thread::spawn(move || flow(flow_shared, payload, version, true));
    }

    let mut events: Vec<term_ui::UiEvent> = Vec::new();
    let mut last_size = (0usize, 0usize);
    loop {
        events.clear();
        con.poll(&mut events);
        for e in events.drain(..).collect::<Vec<_>>() {
            let action = on_event(&shared, e);
            run_action(&shared, action);
        }
        if shared.quit.load(Ordering::SeqCst) {
            break;
        }

        let size = con.size();
        if shared.dirty.swap(false, Ordering::SeqCst) || size != last_size {
            last_size = size;
            let (w, h) = size;
            let (frame, picker_rows) = {
                // 选择框优先：多实例时先让玩家挑实例
                let picker = {
                    let g = shared.pick.lock().unwrap();
                    g.as_ref().map(|p| (p.items.clone(), p.selected))
                };
                if let Some((items, selected)) = picker {
                    let ui = shared.ui.lock().unwrap();
                    let frame = term_ui::layout_picker(
                        &format!("版本：{}", ui.version),
                        &format!("玩家名：{}", ui.player),
                        &format!("游戏目录：{}", ui.data_dir.display()),
                        &items,
                        selected,
                        w,
                        h,
                    );
                    let rows = frame.hint_rows.clone();
                    (frame, Some(rows))
                } else {
                    let ui = shared.ui.lock().unwrap();
                    let snap = Snapshot {
                        version: &ui.version,
                        java: &ui.java,
                        player: &ui.player,
                        percent: ui.percent,
                        step: ui.step,
                        total_steps: STEPS,
                        step_name: &ui.step_name,
                    };
                    let frame = term_ui::layout(&snap, &ui.logs, w, h);
                    (frame, None)
                }
            };
            if let Some(rows) = picker_rows {
                if let Ok(mut g) = shared.pick.lock() {
                    if let Some(p) = g.as_mut() {
                        p.rows = rows;
                    }
                }
            }
            con.paint(&frame);
        }
        std::thread::sleep(Duration::from_millis(40));
    }

    con.leave();
    kill_all(&shared);
    std::process::exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn player_name_follows_exe_name() {
        assert_eq!(
            sanitize_player_name("Steve_01"),
            ("Steve_01".to_string(), false)
        );
        assert_eq!(sanitize_player_name("ab"), ("ab_".to_string(), true));
        let (name, changed) = sanitize_player_name("我的世界.exe名字很长很长很长");
        assert!(changed);
        assert_eq!(name.len(), 16);
        assert!(name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
    }

    #[test]
    fn archive_paths_cannot_escape() {
        assert!(safe_rel("assets/a/b.png").is_some());
        assert!(safe_rel("../evil").is_none());
        assert!(safe_rel("C:/evil").is_none());
        assert!(safe_rel("a\\b").is_none());
        assert!(safe_rel("").is_none());
    }

    #[test]
    fn dir_name_keeps_original_folder() {
        assert_eq!(clean_dir_name(".minecraft"), ".minecraft");
        assert_eq!(clean_dir_name(r"E:\Games\.minecraft\"), ".minecraft");
        assert_eq!(clean_dir_name(""), ".minecraft");
        assert_eq!(clean_dir_name(".."), ".minecraft");
    }
}
