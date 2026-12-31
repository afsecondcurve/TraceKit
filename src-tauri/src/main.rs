#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod flow;
mod logs;
mod model;
mod patching;
mod source;
mod store;

use serde_json::{json, Value};
use sqlx::SqlitePool;
use std::path::{Path, PathBuf};
use store::{db_err, Result};
use tauri::{Manager, State};

struct App {
    db: SqlitePool,
    data_dir: PathBuf,
    lock: tokio::sync::Mutex<()>,
}

#[tauri::command]
async fn snapshot(app: State<'_, App>) -> Result<Value> {
    let (gateway, model_name) = model::settings(&app.db).await?;
    let has_key = model::key(&gateway).ok().flatten().is_some();
    Ok(json!({
        "workspaces": store::workspaces(&app.db).await?,
        "settings": {
            "gateway": gateway,
            "model": model_name,
            "hasKey": has_key
        }
    }))
}

#[tauri::command]
async fn add_workspace(
    app: State<'_, App>,
    name: String,
    dir: String,
    log_path: String,
) -> Result<()> {
    let _guard = app.lock.lock().await;
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err("工作区名称须为 1–80 个字符".into());
    }
    let root = Path::new(&dir);
    let file = Path::new(&log_path);
    #[cfg(windows)]
    for path in [root, file] {
        if !matches!(path.components().next(),Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_)))
        {
            return Err("请选择本机盘符路径".into());
        }
    }
    if !root.is_absolute() || !root.is_dir() {
        return Err("请选择有效的本地源码目录".into());
    }
    if !file.is_absolute() || !file.is_file() || !log_path.to_ascii_lowercase().ends_with(".log") {
        return Err("请选择有效的 .log 文件".into());
    }
    sqlx::query("INSERT INTO workspaces(name,dir,log_path) VALUES(?,?,?)")
        .bind(name)
        .bind(dir)
        .bind(log_path)
        .execute(&app.db)
        .await
        .map_err(db_err)?;
    Ok(())
}

#[tauri::command]
async fn delete_workspace(app: State<'_, App>, id: i64) -> Result<()> {
    let _guard = app.lock.lock().await;
    sqlx::query("DELETE FROM workspaces WHERE id=?")
        .bind(id)
        .execute(&app.db)
        .await
        .map_err(db_err)?;
    Ok(())
}

#[tauri::command]
async fn save_settings(
    app: State<'_, App>,
    gateway: String,
    model: String,
    api_key: String,
    clear_key: bool,
) -> Result<()> {
    let _guard = app.lock.lock().await;
    model::save(&app.db, gateway, model, api_key, clear_key).await
}

#[tauri::command]
async fn scan(app: State<'_, App>, id: i64) -> Result<()> {
    let _guard = app.lock.lock().await;
    store::ingest(&app.db, id).await
}

#[tauri::command]
async fn transition_issue(app: State<'_, App>, id: i64, action: String) -> Result<()> {
    let _guard = app.lock.lock().await;
    store::transition_issue(&app.db, id, &action).await
}

#[tauri::command]
async fn issue_events(app: State<'_, App>, id: i64) -> Result<Value> {
    store::list_events(&app.db, id).await
}

#[tauri::command]
async fn issue_context(app: State<'_, App>, id: i64) -> Result<Value> {
    store::context_view(&app.db, id).await
}

#[tauri::command]
async fn check_patch(app: State<'_, App>, id: i64) -> Result<Value> {
    patching::check(&app.db, id).await
}

#[tauri::command]
async fn analyze(
    app: State<'_, App>,
    id: i64,
    context_hash: String,
    force: Option<bool>,
) -> Result<Value> {
    let _guard = app.lock.lock().await;
    store::analyze(&app.db, id, &context_hash, force.unwrap_or(false)).await
}

#[tauri::command]
async fn apply_patch(app: State<'_, App>, id: i64) -> Result<()> {
    let _guard = app.lock.lock().await;
    patching::apply(&app.db, &app.data_dir, id).await
}

#[tauri::command]
async fn undo_patch(app: State<'_, App>, id: i64) -> Result<()> {
    let _guard = app.lock.lock().await;
    patching::undo(&app.db, &app.data_dir, id).await
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let path = app.path().app_data_dir()?;
            std::fs::create_dir_all(&path)?;
            let data_dir = path.clone();
            let db = tauri::async_runtime::block_on(async move {
                let db = store::connect(&path.join("tracekit.db")).await?;
                sqlx::query("INSERT OR IGNORE INTO settings(id,gateway,model) VALUES(1,'','')")
                    .execute(&db)
                    .await
                    .map_err(db_err)?;
                Ok::<SqlitePool, String>(db)
            })
            .map_err(std::io::Error::other)?;
            app.manage(App {
                db,
                data_dir,
                lock: tokio::sync::Mutex::new(()),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            snapshot,
            add_workspace,
            delete_workspace,
            save_settings,
            scan,
            transition_issue,
            issue_events,
            issue_context,
            check_patch,
            analyze,
            apply_patch,
            undo_patch
        ])
        .run(tauri::generate_context!())
        .expect("TraceKit 启动失败");
}
