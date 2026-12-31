#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod logs;
mod model;
mod store;
use serde_json::{json, Value};
use sqlx::SqlitePool;
use std::path::Path;
use store::{db_err, Result};
use tauri::{Manager, State};
struct App {
    db: SqlitePool,
    lock: tokio::sync::Mutex<()>,
}
#[tauri::command]
async fn snapshot(app: State<'_, App>) -> Result<Value> {
    let (gateway, model) = model::settings(&app.db).await?;
    let has_key = model::key(&gateway).ok().flatten().is_some();
    Ok(
        json!({"workspaces":store::workspaces(&app.db).await?,"settings":{"gateway":gateway,"model":model,"hasKey":has_key}}),
    )
}
#[tauri::command]
async fn add_workspace(
    app: State<'_, App>,
    name: String,
    dir: String,
    log_path: String,
) -> Result<()> {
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
async fn resolve_issue(app: State<'_, App>, id: i64, resolved: bool) -> Result<()> {
    sqlx::query("UPDATE issues SET resolved=? WHERE id=?")
        .bind(resolved)
        .bind(id)
        .execute(&app.db)
        .await
        .map_err(db_err)?;
    Ok(())
}
#[tauri::command]
async fn analyze(
    app: State<'_, App>,
    id: i64,
    preview: String,
    gateway: String,
    model: String,
) -> Result<()> {
    let _guard = app.lock.lock().await;
    model::request(&app.db, id, &preview, &gateway, &model).await
}
fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let path = app.path().app_data_dir()?;
            std::fs::create_dir_all(&path)?;
            let db = tauri::async_runtime::block_on(store::connect(&path.join("tracekit.db")))
                .map_err(std::io::Error::other)?;
            app.manage(App {
                db,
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
            resolve_issue,
            analyze
        ])
        .run(tauri::generate_context!())
        .expect("TraceKit 启动失败");
}
