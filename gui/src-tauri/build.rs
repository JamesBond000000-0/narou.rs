//! ビルドスクリプト:
//! 1. リポジトリ直下の `target/release/` にある Lite 版 `narou_rs.exe` と
//!    `narou_rs_updater.exe` を検出して埋め込み用コードを生成する。
//!    まだビルドされていない場合は何も埋め込まず (警告のみ)、
//!    実行時に同梱exeの探索にフォールバックする (開発用 `cargo check` 対応)。
//! 2. `webnovel/` と `preset/` の配布ファイルも埋め込み、
//!    初回起動時に `%LOCALAPPDATA%\narou-gui\bin\` へ展開できるようにする。
//! 3. Tauri のコンテキスト生成を行う。

use std::path::{Path, PathBuf};

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn rust_path(p: &Path) -> String {
    // 生成コード内の raw 文字列リテラルに入れるためバックスラッシュのまま使う。
    p.to_string_lossy().replace('"', "")
}

fn emit_file_const(out: &mut String, name: &str, path: &Path) {
    if path.is_file() {
        let bytes = std::fs::read(path).unwrap_or_default();
        let len = bytes.len() as u64;
        let hash = fnv1a(&bytes);
        out.push_str(&format!(
            "pub const {name}: Option<(&[u8], u64, u64)> = Some((include_bytes!(r#\"{}\"#), {len}, {hash}));\n",
            rust_path(path)
        ));
        println!("cargo:rerun-if-changed={}", path.display());
    } else {
        out.push_str(&format!(
            "pub const {name}: Option<(&[u8], u64, u64)> = None;\n"
        ));
    }
}

fn collect_files(dir: &Path, base: &Path, acc: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect_files(&path, base, acc);
        } else if path.is_file() {
            // preset/ の利用者設定 (.ini.default でない実設定) は配布物に
            // 含めない。リポジトリの preset/ には既定値系しか無い想定だが、
            // 上流の配布ルールに合わせて除外する。
            let rel = path
                .strip_prefix(base)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if rel == "AozoraEpub3.ini" || rel == "custom_chuki_tag.txt" {
                continue;
            }
            acc.push((rel, path));
        }
    }
}

fn emit_tree_const(out: &mut String, name: &str, files: &[(String, PathBuf)]) {
    out.push_str(&format!("pub static {name}: &[(&str, &[u8])] = &["));
    for (rel, path) in files {
        out.push_str(&format!(
            "(r#\"{rel}\"#, include_bytes!(r#\"{}\"#)),",
            rust_path(path)
        ));
        println!("cargo:rerun-if-changed={}", path.display());
    }
    out.push_str("];\n");
}

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    // src-tauri/ -> gui/ -> リポジトリルート
    let repo_root = manifest_dir.join("../..");
    let release_dir = repo_root.join("target").join("release");

    let mut code = String::new();
    emit_file_const(&mut code, "NAROU_RS", &release_dir.join("narou_rs.exe"));
    emit_file_const(
        &mut code,
        "NAROU_RS_UPDATER",
        &release_dir.join("narou_rs_updater.exe"),
    );

    let mut webnovel_files = Vec::new();
    collect_files(
        &repo_root.join("webnovel"),
        &repo_root.join("webnovel"),
        &mut webnovel_files,
    );
    emit_tree_const(&mut code, "WEBNOVEL_FILES", &webnovel_files);
    println!(
        "cargo:rerun-if-changed={}",
        repo_root.join("webnovel").display()
    );

    let mut preset_files = Vec::new();
    collect_files(
        &repo_root.join("preset"),
        &repo_root.join("preset"),
        &mut preset_files,
    );
    emit_tree_const(&mut code, "PRESET_FILES", &preset_files);
    println!(
        "cargo:rerun-if-changed={}",
        repo_root.join("preset").display()
    );

    for (name, file) in [
        ("LICENSE_TEXT", "LICENSE"),
        ("THIRD_PARTY_LICENSE_TEXT", "Third-Party-License.md"),
    ] {
        let path = repo_root.join(file);
        if path.is_file() {
            code.push_str(&format!(
                "pub const {name}: &[u8] = include_bytes!(r#\"{}\"#);\n",
                rust_path(&path)
            ));
            println!("cargo:rerun-if-changed={}", path.display());
        } else {
            code.push_str(&format!("pub const {name}: &[u8] = &[];\n"));
        }
    }

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    std::fs::write(out_dir.join("embedded.rs"), code).expect("embedded.rs の書き出しに失敗");

    if !release_dir.join("narou_rs.exe").is_file() {
        println!(
            "cargo:warning=narou_rs.exe が見つかりません ({} )。先に `cargo build --release --features lite --bin narou_rs --bin narou_rs_updater` を実行してください。開発時の cargo check では埋め込みなしで続行します。",
            release_dir.display()
        );
    }

    tauri_build::build();
}
