//! narou.rs かんたん起動 GUI (Tauri / Windows)
//!
//! 仕組み:
//! - 本体 `narou_rs.exe` (Lite = AozoraEpub3_Lite 組込み版) と配布ファイル
//!   (`webnovel/`, `preset/`) をビルド時に埋め込み、初回起動時に
//!   `%LOCALAPPDATA%\narou-gui\bin\` へ展開する。利用者は Rust も PATH 設定も不要。
//! - ライブラリフォルダ (既定 `ドキュメント\narou-novels`) が未初期化なら
//!   `narou_rs init` を非対話で実行し、続けて `narou_rs web --no-browser` を起動。
//! - サーバーの stdout からワンタイムチケット付き URL を拾い、Tauri ウィンドウ
//!   (`webui`) で内蔵 Web UI を表示する。Web UI は `X-Frame-Options: DENY` のため
//!   iframe 埋め込みはできず、ウィンドウ自体を localhost へナビゲートする。
//! - ランチャー (`main`) ウィンドウを閉じるとサーバーも終了する。
//!   Web UI ウィンドウを閉じてもサーバーは動き続け、ランチャーから再表示できる。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::webview::{DownloadEvent, NewWindowFeatures, NewWindowResponse};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};
use url::Url;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// build.rs が生成する埋め込み資産。
mod embedded {
    include!(concat!(env!("OUT_DIR"), "/embedded.rs"));
}

fn no_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

// ---------------------------------------------------------------------------
// 設定・状態
// ---------------------------------------------------------------------------

#[derive(Clone, Serialize, Deserialize)]
struct GuiConfig {
    library_dir: String,
}

struct Inner {
    config_dir: PathBuf,
    config_path: PathBuf,
    config: Mutex<GuiConfig>,
    child: Mutex<Option<Child>>,
    logs: Mutex<VecDeque<String>>,
    ticket_url: Mutex<Option<String>>,
    base_url: Mutex<Option<String>>,
    ready: AtomicBool,
    starting: AtomicBool,
    generation: AtomicUsize,
    force_destroy: AtomicBool,
    popup_counter: AtomicUsize,
    window_ticket: Mutex<Option<String>>,
}

#[derive(Clone, Serialize)]
struct StatePayload {
    library_dir: String,
    initialized: bool,
    running: bool,
    starting: bool,
    base_url: Option<String>,
    logs: Vec<String>,
}

#[derive(Clone, Serialize)]
struct ReadyPayload {
    base_url: String,
}

#[derive(Clone, Serialize)]
struct ExitedPayload {
    code: Option<i32>,
}

fn local_app_data() -> PathBuf {
    if let Ok(v) = std::env::var("LOCALAPPDATA") {
        if !v.is_empty() {
            return PathBuf::from(v);
        }
    }
    let home = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join("AppData").join("Local")
}

fn user_profile() -> PathBuf {
    PathBuf::from(std::env::var("USERPROFILE").unwrap_or_else(|_| ".".to_string()))
}

fn default_library_dir() -> PathBuf {
    let docs = user_profile().join("Documents");
    let base = if docs.is_dir() { docs } else { user_profile() };
    base.join("narou-novels")
}

fn downloads_dir() -> PathBuf {
    let dl = user_profile().join("Downloads");
    if dl.is_dir() {
        dl
    } else {
        user_profile()
    }
}

impl Inner {
    fn new() -> Self {
        let config_dir = local_app_data().join("narou-gui");
        let _ = std::fs::create_dir_all(&config_dir);
        let config_path = config_dir.join("config.json");
        let mut config = std::fs::read_to_string(&config_path)
            .ok()
            .and_then(|s| serde_json::from_str::<GuiConfig>(&s).ok())
            .unwrap_or_else(|| GuiConfig {
                library_dir: default_library_dir().to_string_lossy().into_owned(),
            });
        if config.library_dir.trim().is_empty() {
            config.library_dir = default_library_dir().to_string_lossy().into_owned();
        }
        Inner {
            config_dir,
            config_path,
            config: Mutex::new(config),
            child: Mutex::new(None),
            logs: Mutex::new(VecDeque::new()),
            ticket_url: Mutex::new(None),
            base_url: Mutex::new(None),
            ready: AtomicBool::new(false),
            starting: AtomicBool::new(false),
            generation: AtomicUsize::new(0),
            force_destroy: AtomicBool::new(false),
            popup_counter: AtomicUsize::new(0),
            window_ticket: Mutex::new(None),
        }
    }

    fn library_dir(&self) -> PathBuf {
        let s = self.config.lock().unwrap().library_dir.clone();
        if s.trim().is_empty() {
            default_library_dir()
        } else {
            PathBuf::from(s)
        }
    }

    fn save_config(&self, cfg: &GuiConfig) {
        let _ = std::fs::create_dir_all(&self.config_dir);
        if let Ok(s) = serde_json::to_string_pretty(cfg) {
            let _ = std::fs::write(&self.config_path, s);
        }
    }

    fn push_log(&self, app: &AppHandle, line: String) {
        {
            let mut logs = self.logs.lock().unwrap();
            logs.push_back(line.clone());
            while logs.len() > 400 {
                logs.pop_front();
            }
        }
        let _ = app.emit("log-line", line);
    }

    fn payload(&self) -> StatePayload {
        let lib = self.library_dir();
        let logs: Vec<String> = {
            let guard = self.logs.lock().unwrap();
            let skip = guard.len().saturating_sub(200);
            guard.iter().skip(skip).cloned().collect()
        };
        StatePayload {
            initialized: lib.join(".narou").is_dir(),
            library_dir: lib.to_string_lossy().into_owned(),
            running: self.ready.load(Ordering::SeqCst),
            starting: self.starting.load(Ordering::SeqCst),
            base_url: self.base_url.lock().unwrap().clone(),
            logs,
        }
    }
}

// ---------------------------------------------------------------------------
// ハッシュと埋め込み資産の展開
// ---------------------------------------------------------------------------

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn fnv_of_file(path: &Path) -> Option<u64> {
    std::fs::read(path).ok().map(|b| fnv1a(&b))
}

/// 1 本の埋め込み exe を bin ディレクトリへ展開する。
/// セルフアップデートで差し替えられた exe は尊重し (marker と不一致なら置き換えない)、
/// 自分が展開した旧版だけを新しい埋め込み版で上書きする。
fn ensure_binary(
    bin_dir: &Path,
    name: &str,
    embedded: Option<(&[u8], u64, u64)>,
) -> Option<PathBuf> {
    let (bytes, _len, hash) = embedded?;
    let _ = std::fs::create_dir_all(bin_dir);
    let dest = bin_dir.join(name);
    let marker = bin_dir.join(format!("{name}.fnv"));
    let marker_hash = std::fs::read_to_string(&marker)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok());

    let final_path: PathBuf = if dest.is_file() {
        let cur = fnv_of_file(&dest);
        if cur == Some(hash) {
            dest.clone()
        } else if marker_hash.is_some() && marker_hash == cur {
            // 自分が展開した旧版。新しい埋め込み版で置き換える。
            // 実行中で書き換えできない場合はファイル名を変えて展開する。
            if std::fs::write(&dest, bytes).is_ok() {
                dest.clone()
            } else {
                let alt = bin_dir.join(format!("{}-{hash:x}.exe", name.trim_end_matches(".exe")));
                if std::fs::write(&alt, bytes).is_ok() {
                    alt
                } else {
                    dest.clone()
                }
            }
        } else {
            // 外部 (セルフアップデート等) で差し替えられた exe を尊重する。
            dest.clone()
        }
    } else if std::fs::write(&dest, bytes).is_ok() {
        dest.clone()
    } else {
        return None;
    };

    let final_hash = fnv_of_file(&final_path).unwrap_or(hash);
    let _ = std::fs::write(&marker, final_hash.to_string());
    Some(final_path)
}

fn ensure_extracted(inner: &Inner, app: &AppHandle) -> PathBuf {
    let bin_dir = inner.config_dir.join("bin");
    let _ = std::fs::create_dir_all(&bin_dir);
    ensure_binary(&bin_dir, "narou_rs.exe", embedded::NAROU_RS);
    ensure_binary(&bin_dir, "narou_rs_updater.exe", embedded::NAROU_RS_UPDATER);

    // webnovel/ はサイト定義の種。更新時は常に最新の同梱版でそろえる
    // (利用者の編集コピーはライブラリ側 webnovel/ にあり、こちらは触らない)。
    let webnovel_dir = bin_dir.join("webnovel");
    let _ = std::fs::create_dir_all(&webnovel_dir);
    for &(rel, bytes) in embedded::WEBNOVEL_FILES {
        let dest = webnovel_dir.join(rel);
        if let Some(parent) = dest.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::write(&dest, bytes).is_err() {
            inner.push_log(app, format!("展開に失敗しました: {}", dest.display()));
        }
    }

    // preset/ は利用者が作る設定 (AozoraEpub3.ini 等) が同居するため不足分だけ書く。
    let preset_dir = bin_dir.join("preset");
    let _ = std::fs::create_dir_all(&preset_dir);
    for &(rel, bytes) in embedded::PRESET_FILES {
        let dest = preset_dir.join(rel);
        if !dest.exists() {
            if let Some(parent) = dest.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(&dest, bytes);
        }
    }

    for (name, bytes) in [
        ("LICENSE", embedded::LICENSE_TEXT),
        ("Third-Party-License.md", embedded::THIRD_PARTY_LICENSE_TEXT),
    ] {
        if !bytes.is_empty() {
            let dest = bin_dir.join(name);
            if !dest.exists() {
                let _ = std::fs::write(&dest, bytes);
            }
        }
    }
    bin_dir
}

fn resolve_narou_rs(inner: &Inner, app: &AppHandle) -> Result<PathBuf, String> {
    if let Ok(v) = std::env::var("NAROU_RS_EXE") {
        let p = PathBuf::from(&v);
        if p.is_file() {
            return Ok(p);
        }
    }
    if embedded::NAROU_RS.is_some() {
        let bin = ensure_extracted(inner, app);
        let p = bin.join("narou_rs.exe");
        if p.is_file() {
            return Ok(p);
        }
    }
    // 開発時フォールバック: GUI exe の近傍やリポジトリの target/ を探す。
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent().map(Path::to_path_buf);
        for _ in 0..7 {
            let Some(d) = dir else { break };
            candidates.push(d.join("narou_rs.exe"));
            candidates.push(d.join("target").join("release").join("narou_rs.exe"));
            candidates.push(d.join("target").join("debug").join("narou_rs.exe"));
            dir = d.parent().map(Path::to_path_buf);
        }
    }
    for c in candidates {
        if c.is_file() {
            return Ok(c);
        }
    }
    Err(
        "narou_rs 本体 (narou_rs.exe) が見つかりません。".to_string()
            + "同梱版の場合はアプリを再起動してください。"
            + "開発時はリポジトリで先に narou_rs をビルドしてください。",
    )
}

// ---------------------------------------------------------------------------
// ライブラリ初期化とサーバー起動
// ---------------------------------------------------------------------------

fn ensure_library(inner: &Inner, app: &AppHandle, exe: &Path, lib: &Path) -> Result<(), String> {
    std::fs::create_dir_all(lib)
        .map_err(|e| format!("ライブラリフォルダを作成できません {}: {e}", lib.display()))?;
    if lib.join(".narou").is_dir() {
        return Ok(());
    }
    inner.push_log(
        app,
        format!("ライブラリを初期化しています: {}", lib.display()),
    );
    let mut cmd = Command::new(exe);
    cmd.arg("init")
        .current_dir(lib)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    no_window(&mut cmd);
    let output = cmd
        .output()
        .map_err(|e| format!("初期化コマンドを起動できません: {e}"))?;
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        inner.push_log(app, line.to_string());
    }
    for line in String::from_utf8_lossy(&output.stderr).lines() {
        inner.push_log(app, line.to_string());
    }
    if !output.status.success() {
        return Err(format!(
            "ライブラリの初期化に失敗しました (終了コード {:?})。ログを確認してください。",
            output.status.code()
        ));
    }
    if !lib.join(".narou").is_dir() {
        return Err("初期化が完了しませんでした (.narou フォルダが見つかりません)。".to_string());
    }
    let _ = inner;
    Ok(())
}

/// 行から URL を取り出す。ticket_only の場合はワンタイムチケット付き URL だけを対象にする。
fn extract_url(line: &str, ticket_only: bool) -> Option<String> {
    let start = line.find("http://").or_else(|| line.find("https://"))?;
    let rest = &line[start..];
    let end = rest
        .find(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '<' || c == '>')
        .unwrap_or(rest.len());
    let url = rest[..end].trim_end_matches(['.', ',', '、', '。']);
    if ticket_only && !url.contains("narou_ui_token=") {
        return None;
    }
    if url.is_empty() {
        None
    } else {
        Some(url.to_string())
    }
}

fn base_url_of(url: &str) -> String {
    let base = url.split('?').next().unwrap_or(url);
    if base.ends_with('/') {
        base.to_string()
    } else {
        format!("{base}/")
    }
}

fn kill_server_tree(inner: &Inner) {
    inner.generation.fetch_add(1, Ordering::SeqCst);
    let pid = {
        let guard = inner.child.lock().unwrap();
        guard.as_ref().map(|c| c.id())
    };
    if let Some(pid) = pid {
        let mut cmd = Command::new("taskkill");
        cmd.arg("/PID")
            .arg(pid.to_string())
            .arg("/T")
            .arg("/F")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        no_window(&mut cmd);
        let _ = cmd.status();
    }
    let taken = inner.child.lock().unwrap().take();
    if let Some(mut child) = taken {
        let _ = child.wait();
    }
    *inner.ticket_url.lock().unwrap() = None;
    *inner.base_url.lock().unwrap() = None;
    inner.ready.store(false, Ordering::SeqCst);
}

fn child_exited(inner: &Inner) -> bool {
    let guard = inner.child.lock().unwrap();
    guard.is_none()
}

fn start_server_internal(app: &AppHandle, inner: &Arc<Inner>) -> Result<String, String> {
    if inner.starting.swap(true, Ordering::SeqCst) {
        // 別の呼び出しが起動中。完了を待つ。
        let deadline = Instant::now() + Duration::from_secs(120);
        while Instant::now() < deadline {
            if inner.ready.load(Ordering::SeqCst) {
                return Ok(inner.base_url.lock().unwrap().clone().unwrap_or_default());
            }
            if !inner.starting.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        return Err(
            "サーバーの起動処理が終わりましたが起動していません。ログを確認してください。"
                .to_string(),
        );
    }
    let result = start_server_inner(app, inner);
    inner.starting.store(false, Ordering::SeqCst);
    result
}

fn start_server_inner(app: &AppHandle, inner: &Arc<Inner>) -> Result<String, String> {
    if inner.ready.load(Ordering::SeqCst) {
        let alive = {
            let mut guard = inner.child.lock().unwrap();
            match guard.as_mut() {
                Some(c) => c.try_wait().is_ok_and(|s| s.is_none()),
                None => false,
            }
        };
        if alive {
            return Ok(inner.base_url.lock().unwrap().clone().unwrap_or_default());
        }
    }
    kill_server_tree(inner);

    let exe = resolve_narou_rs(inner, app)?;
    let lib = inner.library_dir();
    ensure_library(inner, app, &exe, &lib)?;

    let generation = inner.generation.fetch_add(1, Ordering::SeqCst) + 1;
    inner.push_log(
        app,
        format!("サーバーを起動しています (ライブラリ: {})…", lib.display()),
    );

    let mut cmd = Command::new(&exe);
    cmd.arg("web")
        .arg("--no-browser")
        .current_dir(&lib)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    no_window(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("サーバーを起動できません: {e}"))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    *inner.child.lock().unwrap() = Some(child);

    // stdout リーダー: ログ転送とチケット付き URL の検出。
    if let Some(out) = stdout {
        let inner2 = Arc::clone(inner);
        let app2 = app.clone();
        std::thread::spawn(move || {
            let reader = BufReader::new(out);
            for line in reader.lines() {
                let Ok(line) = line else { break };
                inner2.push_log(&app2, line.clone());
                if inner2.generation.load(Ordering::SeqCst) != generation {
                    continue;
                }
                if let Some(ticket_url) = extract_url(&line, true) {
                    let base = base_url_of(&ticket_url);
                    *inner2.ticket_url.lock().unwrap() = Some(ticket_url);
                    *inner2.base_url.lock().unwrap() = Some(base.clone());
                    if !inner2.ready.swap(true, Ordering::SeqCst) {
                        let _ = app2.emit("server-ready", ReadyPayload { base_url: base });
                    }
                } else if let Some(plain) = extract_url(&line, false) {
                    let mut slot = inner2.base_url.lock().unwrap();
                    if slot.is_none() {
                        *slot = Some(base_url_of(&plain));
                    }
                }
            }
        });
    }
    if let Some(err) = stderr {
        let inner3 = Arc::clone(inner);
        let app3 = app.clone();
        std::thread::spawn(move || {
            let reader = BufReader::new(err);
            for line in reader.lines() {
                let Ok(line) = line else { break };
                inner3.push_log(&app3, line);
            }
        });
    }

    // 終了監視スレッド。
    {
        let inner4 = Arc::clone(inner);
        let app4 = app.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(400));
            if inner4.generation.load(Ordering::SeqCst) != generation {
                return;
            }
            let exited = {
                let mut guard = inner4.child.lock().unwrap();
                let mut found: Option<Option<i32>> = None;
                let mut still_running = false;
                if let Some(c) = guard.as_mut() {
                    match c.try_wait() {
                        Ok(Some(status)) => found = Some(status.code()),
                        Ok(None) => still_running = true,
                        Err(_) => still_running = true,
                    }
                }
                if found.is_some() {
                    let _dropped = guard.take();
                }
                if still_running {
                    None
                } else if found.is_some() {
                    found
                } else {
                    // 子プロセスが取り出されている (kill 側で処理中)
                    return;
                }
            };
            if let Some(code) = exited {
                *inner4.ticket_url.lock().unwrap() = None;
                *inner4.base_url.lock().unwrap() = None;
                inner4.ready.store(false, Ordering::SeqCst);
                inner4.push_log(&app4, format!("サーバーが終了しました (コード {code:?})"));
                let _ = app4.emit("server-exited", ExitedPayload { code });
                return;
            }
        });
    }

    // 起動完了待ち。
    let deadline = Instant::now() + Duration::from_secs(90);
    while Instant::now() < deadline {
        if inner.ready.load(Ordering::SeqCst) {
            return Ok(inner.base_url.lock().unwrap().clone().unwrap_or_default());
        }
        if child_exited(inner) {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    if inner.ready.load(Ordering::SeqCst) {
        return Ok(inner.base_url.lock().unwrap().clone().unwrap_or_default());
    }
    let tail: Vec<String> = {
        let guard = inner.logs.lock().unwrap();
        let skip = guard.len().saturating_sub(5);
        guard.iter().skip(skip).cloned().collect()
    };
    kill_server_tree(inner);
    Err(format!(
        "サーバーが起動しませんでした。直近のログ:\n{}",
        tail.join("\n")
    ))
}

// ---------------------------------------------------------------------------
// ウィンドウ・ブラウザ・ダウンロードの扱い
// ---------------------------------------------------------------------------

fn is_local_url(url: &Url) -> bool {
    url.scheme() == "http"
        && matches!(
            url.host_str(),
            Some("127.0.0.1" | "localhost" | "::1" | "[::1]")
        )
}

fn open_in_browser(url: &str) {
    let mut cmd = Command::new("rundll32");
    cmd.arg("url.dll,FileProtocolHandler")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    no_window(&mut cmd);
    let _ = cmd.spawn();
}

fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "download".to_string()
    } else {
        trimmed.to_string()
    }
}

fn suggested_name(url: &str, destination: &Path) -> String {
    if let Some(name) = destination.file_name().and_then(|n| n.to_str()) {
        if !name.trim().is_empty() {
            return sanitize_filename(name);
        }
    }
    let path = url.split(['?', '#']).next().unwrap_or(url);
    if let Some(last) = path.rsplit('/').next() {
        if !last.is_empty() {
            return sanitize_filename(last);
        }
    }
    "download".to_string()
}

fn unique_path(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("download")
        .to_string();
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
    let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
    for i in 1..100 {
        let name = if ext.is_empty() {
            format!("{stem} ({i})")
        } else {
            format!("{stem} ({i}).{ext}")
        };
        let cand = parent.join(name);
        if !cand.exists() {
            return cand;
        }
    }
    path.to_path_buf()
}

fn download_destination(url: &str, destination: &Path) -> PathBuf {
    let downloads = downloads_dir();
    let name = suggested_name(url, destination);
    let _ = std::fs::create_dir_all(&downloads);
    unique_path(&downloads.join(name))
}

fn make_navigation_guard() -> impl Fn(&Url) -> bool + Send + 'static {
    move |url: &Url| {
        if is_local_url(url) {
            true
        } else {
            if matches!(url.scheme(), "http" | "https") {
                open_in_browser(url.as_str());
            }
            false
        }
    }
}

/// ポップアップ (`window.open`) 用ハンドラ。localhost は Tauri ウィンドウで、
/// 外部 URL は既定ブラウザで開く。ポップアップ内の `window.open` (2 段目) は
/// ブラウザに任せる (再帰ハンドラの型問題を避けるため)。
fn make_popup_handler<R: tauri::Runtime>(
    app: AppHandle<R>,
    inner: Arc<Inner>,
) -> impl Fn(Url, NewWindowFeatures) -> NewWindowResponse<R> + Send + Sync + 'static {
    move |url: Url, features: NewWindowFeatures| {
        if !is_local_url(&url) {
            if matches!(url.scheme(), "http" | "https") {
                open_in_browser(url.as_str());
            }
            return NewWindowResponse::Deny;
        }
        let n = inner.popup_counter.fetch_add(1, Ordering::SeqCst) + 1;
        let label = format!("popup-{n}");
        let builder = WebviewWindowBuilder::new(&app, label, WebviewUrl::External(url.clone()))
            .window_features(features)
            .title("narou.rs")
            .inner_size(1024.0, 720.0)
            .on_document_title_changed(|window, title| {
                let _ = window.set_title(&title);
            })
            .on_download(|_webview, event| {
                if let DownloadEvent::Requested { url, destination } = event {
                    *destination = download_destination(url.as_str(), destination);
                }
                true
            })
            .on_navigation(make_navigation_guard())
            .on_new_window(|url2: Url, _features: NewWindowFeatures| {
                if !is_local_url(&url2) && matches!(url2.scheme(), "http" | "https") {
                    open_in_browser(url2.as_str());
                }
                NewWindowResponse::Deny
            });
        match builder.build() {
            Ok(window) => NewWindowResponse::Create { window },
            Err(_) => NewWindowResponse::Deny,
        }
    }
}

fn open_webui_window(app: &AppHandle, inner: &Arc<Inner>) -> Result<(), String> {
    let ticket = inner
        .ticket_url
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "サーバーが起動していません。先に起動してください。".to_string())?;
    let url: Url = ticket
        .parse()
        .map_err(|e| format!("サーバーURLが不正です: {e}"))?;

    if let Some(existing) = app.get_webview_window("webui") {
        let used = inner.window_ticket.lock().unwrap().clone();
        if used.as_deref() == Some(ticket.as_str()) {
            let _ = existing.show();
            let _ = existing.unminimize();
            let _ = existing.set_focus();
            return Ok(());
        }
        // サーバー再起動などでチケットが変わった場合は作り直す。
        inner.force_destroy.store(true, Ordering::SeqCst);
        let _ = existing.destroy();
        inner.force_destroy.store(false, Ordering::SeqCst);
    }

    let builder = WebviewWindowBuilder::new(app, "webui", WebviewUrl::External(url))
        .title("narou.rs")
        .inner_size(1320.0, 860.0)
        .min_inner_size(880.0, 600.0)
        .on_document_title_changed(|window, title| {
            let _ = window.set_title(&title);
        })
        .on_download(|_webview, event| {
            if let DownloadEvent::Requested { url, destination } = event {
                *destination = download_destination(url.as_str(), destination);
            }
            true
        })
        .on_navigation(make_navigation_guard())
        .on_new_window(make_popup_handler(app.clone(), Arc::clone(inner)));
    builder
        .build()
        .map_err(|e| format!("Web UI ウィンドウを開けませんでした: {e}"))?;
    *inner.window_ticket.lock().unwrap() = Some(ticket);
    Ok(())
}

// ---------------------------------------------------------------------------
// Tauri コマンド
// ---------------------------------------------------------------------------

#[tauri::command]
fn get_state(state: State<'_, Arc<Inner>>) -> StatePayload {
    state.payload()
}

#[tauri::command]
async fn start_server(
    app: AppHandle,
    state: State<'_, Arc<Inner>>,
) -> Result<StatePayload, String> {
    let inner = Arc::clone(&*state);
    let inner2 = Arc::clone(&inner);
    tauri::async_runtime::spawn_blocking(move || start_server_internal(&app, &inner2))
        .await
        .map_err(|e| e.to_string())??;
    Ok(inner.payload())
}

#[tauri::command]
async fn restart_server(
    app: AppHandle,
    state: State<'_, Arc<Inner>>,
) -> Result<StatePayload, String> {
    let inner = Arc::clone(&*state);
    let inner2 = Arc::clone(&inner);
    tauri::async_runtime::spawn_blocking(move || {
        kill_server_tree(&inner2);
        start_server_internal(&app, &inner2)
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(inner.payload())
}

#[tauri::command]
async fn stop_server(state: State<'_, Arc<Inner>>) -> Result<StatePayload, String> {
    let inner = Arc::clone(&*state);
    let inner2 = Arc::clone(&inner);
    tauri::async_runtime::spawn_blocking(move || kill_server_tree(&inner2))
        .await
        .map_err(|e| e.to_string())?;
    Ok(inner.payload())
}

#[tauri::command]
async fn open_webui(app: AppHandle, state: State<'_, Arc<Inner>>) -> Result<(), String> {
    let inner = Arc::clone(&*state);
    open_webui_window(&app, &inner)
}

#[tauri::command]
fn open_browser(state: State<'_, Arc<Inner>>) -> Result<(), String> {
    let inner = Arc::clone(&*state);
    let ticket = inner
        .ticket_url
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "サーバーが起動していません。".to_string())?;
    open_in_browser(&ticket);
    Ok(())
}

#[tauri::command]
async fn choose_library(state: State<'_, Arc<Inner>>) -> Result<Option<String>, String> {
    let inner = Arc::clone(&*state);
    let chosen = tauri::async_runtime::spawn_blocking(move || {
        rfd::FileDialog::new()
            .set_title("小説ライブラリのフォルダを選択")
            .pick_folder()
    })
    .await
    .map_err(|e| e.to_string())?;
    match chosen {
        Some(path) => {
            let s = path.to_string_lossy().into_owned();
            {
                let mut cfg = inner.config.lock().unwrap();
                cfg.library_dir = s.clone();
                inner.save_config(&cfg);
            }
            Ok(Some(s))
        }
        None => Ok(None),
    }
}

#[tauri::command]
fn open_library_folder(state: State<'_, Arc<Inner>>) -> Result<(), String> {
    let inner = Arc::clone(&*state);
    let lib = inner.library_dir();
    std::fs::create_dir_all(&lib)
        .map_err(|e| format!("フォルダを作成できません {}: {e}", lib.display()))?;
    let mut cmd = Command::new("explorer.exe");
    cmd.arg(&lib).stdin(Stdio::null());
    no_window(&mut cmd);
    cmd.spawn()
        .map_err(|e| format!("エクスプローラーを起動できません: {e}"))?;
    Ok(())
}

#[tauri::command]
fn quit_app(app: AppHandle, state: State<'_, Arc<Inner>>) {
    let inner = Arc::clone(&*state);
    kill_server_tree(&inner);
    app.exit(0);
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------

fn main() {
    let inner = Arc::new(Inner::new());

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.show();
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
        }))
        .manage(inner)
        .invoke_handler(tauri::generate_handler![
            get_state,
            start_server,
            restart_server,
            stop_server,
            open_webui,
            open_browser,
            choose_library,
            open_library_folder,
            quit_app,
        ])
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let label = window.label().to_owned();
                let inner: Arc<Inner> = Arc::clone(&window.app_handle().state::<Arc<Inner>>());
                if label == "webui" {
                    if !inner.force_destroy.load(Ordering::SeqCst) {
                        api.prevent_close();
                        let _ = window.hide();
                    }
                } else if label == "main" {
                    api.prevent_close();
                    kill_server_tree(&inner);
                    window.app_handle().exit(0);
                }
            }
        })
        .setup(|app| {
            let handle = app.handle().clone();
            let inner: Arc<Inner> = Arc::clone(&handle.state::<Arc<Inner>>());
            std::thread::spawn(move || match start_server_internal(&handle, &inner) {
                Ok(base) => {
                    inner.push_log(&handle, format!("サーバーを起動しました: {base}"));
                }
                Err(e) => {
                    inner.push_log(&handle, format!("起動エラー: {e}"));
                    let _ = handle.emit("gui-error", e);
                }
            });
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("Tauri アプリの初期化に失敗しました")
        .run(|app_handle, event| {
            if let tauri::RunEvent::ExitRequested { .. } = event {
                let inner: Arc<Inner> = Arc::clone(&app_handle.state::<Arc<Inner>>());
                kill_server_tree(&inner);
            }
        });
}
