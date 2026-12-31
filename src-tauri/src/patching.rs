use crate::{
    flow,
    logs::sha256_hex,
    source,
    store::{db_err, Result},
};
use serde_json::{json, Value};
use sqlx::{Row, SqlitePool};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

fn nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

pub fn atomic_write_and_verify(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().ok_or("目标路径无父目录")?;
    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    let original_perms = fs::metadata(path).ok().map(|m| m.permissions());
    let expected_sha = sha256_hex(bytes);

    for attempt in 0..20u32 {
        let tmp = parent.join(format!(
            ".{file_name}.tracekit-{}-{}-{attempt}.tmp",
            std::process::id(),
            nanos()
        ));
        let opened = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp);
        let mut file = match opened {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err("无法创建临时文件".into()),
        };
        let write_res = file.write_all(bytes).and_then(|_| file.sync_all());
        drop(file);
        if write_res.is_err() {
            let _ = fs::remove_file(&tmp);
            return Err("写入临时文件失败，原文件未改动".into());
        }
        if let Some(perms) = original_perms.clone() {
            let _ = fs::set_permissions(&tmp, perms);
        }
        if fs::rename(&tmp, path).is_err() {
            let _ = fs::remove_file(&tmp);
            return Err("原子替换文件失败，原文件未改动".into());
        }
        let read_back = fs::read(path).map_err(|_| "写入后读取校验失败")?;
        if sha256_hex(&read_back) != expected_sha {
            return Err("写入后哈希校验失败".into());
        }
        return Ok(());
    }
    Err("无法生成唯一的临时文件名".into())
}

fn write_backup(
    data_dir: &Path,
    patch_id: i64,
    bytes: &[u8],
    expected_sha: &str,
) -> Result<String> {
    let dir = data_dir.join("backups").join(patch_id.to_string());
    fs::create_dir_all(&dir).map_err(|_| "无法创建备份目录")?;
    for attempt in 0..10u32 {
        let file = dir.join(format!("original-{}-{attempt}.bin", nanos()));
        let opened = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&file);
        let mut f = match opened {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err("无法创建备份文件".into()),
        };
        if f.write_all(bytes).and_then(|_| f.sync_all()).is_err() {
            drop(f);
            let _ = fs::remove_file(&file);
            return Err("写入备份文件失败".into());
        }
        drop(f);
        let read_back = fs::read(&file).map_err(|_| "读取备份校验失败")?;
        if sha256_hex(&read_back) != expected_sha {
            let _ = fs::remove_file(&file);
            return Err("备份哈希校验失败，未修改原文件".into());
        }
        return Ok(file.to_string_lossy().into_owned());
    }
    Err("无法创建唯一备份文件".into())
}

fn read_workspace_file(root: &Path, rel_path: &str) -> Result<(PathBuf, String, Vec<u8>)> {
    let (target, _norm) = source::resolve_safe(root, rel_path)?;
    let bytes = fs::read(&target).map_err(|_| "读取目标文件失败")?;
    if bytes.contains(&0) || std::str::from_utf8(&bytes).is_err() {
        return Err("目标文件不是有效的 UTF-8 文本文件".into());
    }
    let sha = sha256_hex(&bytes);
    Ok((target, sha, bytes))
}

struct PatchRow {
    id: i64,
    rel_path: String,
    old_text: String,
    new_text: String,
    base_sha256: String,
    applied_sha256: String,
    backup_path: String,
    start_line: i64,
    state: String,
}

async fn load_patch(db: &SqlitePool, issue: i64, state: &str) -> Result<Option<PatchRow>> {
    let row = sqlx::query(
        "SELECT id,rel_path,old_text,new_text,base_sha256,applied_sha256,backup_path,start_line,state \
         FROM patches WHERE issue=? AND state=? ORDER BY id DESC LIMIT 1",
    )
    .bind(issue)
    .bind(state)
    .fetch_optional(db)
    .await
    .map_err(db_err)?;
    Ok(row.map(|r| PatchRow {
        id: r.get(0),
        rel_path: r.get(1),
        old_text: r.get(2),
        new_text: r.get(3),
        base_sha256: r.get(4),
        applied_sha256: r.get(5),
        backup_path: r.get(6),
        start_line: r.get(7),
        state: r.get(8),
    }))
}

async fn load_issue_ws_status(db: &SqlitePool, id: i64) -> Result<(i64, String)> {
    sqlx::query_as("SELECT workspace,status FROM issues WHERE id=?")
        .bind(id)
        .fetch_one(db)
        .await
        .map_err(db_err)
}

async fn workspace_dir(db: &SqlitePool, ws: i64) -> Result<PathBuf> {
    let dir: String = sqlx::query_scalar("SELECT dir FROM workspaces WHERE id=?")
        .bind(ws)
        .fetch_one(db)
        .await
        .map_err(db_err)?;
    Ok(PathBuf::from(dir))
}

async fn add_event_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    issue: i64,
    kind: &str,
    detail: &str,
) -> Result<()> {
    sqlx::query("INSERT INTO issue_events(issue,kind,detail) VALUES(?,?,?)")
        .bind(issue)
        .bind(kind)
        .bind(detail)
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    Ok(())
}

/// 冲突审计独立提交：主操作失败回滚时仍保留拒绝原因供用户排查。
async fn record_conflict(db: &SqlitePool, id: i64, detail: &str) -> Result<()> {
    sqlx::query("INSERT INTO issue_events(issue,kind,detail) VALUES(?,?,?)")
        .bind(id)
        .bind("conflict")
        .bind(detail)
        .execute(db)
        .await
        .map_err(db_err)?;
    Ok(())
}

pub async fn check(db: &SqlitePool, id: i64) -> Result<Value> {
    let (ws, status) = load_issue_ws_status(db, id).await?;
    let active = load_patch(db, id, "proposed")
        .await?
        .or(load_patch(db, id, "applied").await?);
    let Some(p) = active else {
        return Ok(
            json!({"hasPatch":false,"canApply":false,"canUndo":false,"blocker":"尚未生成推荐补丁"}),
        );
    };
    let root = workspace_dir(db, ws).await?;
    let fs_check = read_workspace_file(&root, &p.rel_path);
    let (current_sha, matches, fs_error) = match &fs_check {
        Ok((_path, sha, bytes)) => {
            let text = std::str::from_utf8(bytes).unwrap_or("");
            (
                sha.clone(),
                text.matches(&p.old_text).count() as i64,
                String::new(),
            )
        }
        Err(e) => (String::new(), -1, e.clone()),
    };
    let apply_transition_ok = flow::transition(&status, "apply").is_some();
    let undo_transition_ok = flow::transition(&status, "undo").is_some();
    let base_ok = current_sha == p.base_sha256 && matches == 1;
    let backup_ok = !p.backup_path.is_empty() && Path::new(&p.backup_path).is_file();

    let can_apply =
        apply_transition_ok && !p.old_text.is_empty() && base_ok && p.state == "proposed";
    let apply_blocker = if can_apply {
        String::new()
    } else if !fs_error.is_empty() {
        fs_error.clone()
    } else if !apply_transition_ok {
        format!("当前状态「{}」不可直接应用补丁", flow::label(&status))
    } else if p.state != "proposed" {
        "该补丁已应用或已失效".into()
    } else {
        "本地文件与补丁基线不一致（可能已修改），请重新分析".into()
    };

    let can_undo = undo_transition_ok
        && p.state == "applied"
        && !current_sha.is_empty()
        && current_sha == p.applied_sha256
        && backup_ok;
    let undo_blocker = if can_undo {
        String::new()
    } else if !undo_transition_ok || p.state != "applied" {
        "当前状态不可撤销补丁".into()
    } else if current_sha != p.applied_sha256 {
        "文件在应用后又被修改，撤销会覆盖后续改动，已禁止直接撤销".into()
    } else {
        "备份文件不可用，无法安全撤销".into()
    };

    Ok(json!({
        "hasPatch": true,
        "patchId": p.id,
        "relPath": p.rel_path,
        "oldText": p.old_text,
        "newText": p.new_text,
        "startLine": p.start_line,
        "state": p.state,
        "baseSha256": p.base_sha256,
        "currentSha256": current_sha,
        "matches": matches,
        "canApply": can_apply,
        "applyBlocker": apply_blocker,
        "canUndo": can_undo,
        "undoBlocker": undo_blocker,
    }))
}

pub async fn apply(db: &SqlitePool, data_dir: &Path, id: i64) -> Result<()> {
    let (ws, status) = load_issue_ws_status(db, id).await?;
    if flow::transition(&status, "apply") != Some("applied") {
        return Err(format!(
            "当前状态「{}」不允许应用补丁（需先完成审阅且处于待确认状态）",
            flow::label(&status)
        ));
    }
    let p = load_patch(db, id, "proposed")
        .await?
        .ok_or("当前没有可应用的推荐补丁，请先请求 AI 分析")?;
    let root = workspace_dir(db, ws).await?;
    let (target, current_sha, raw_bytes) = match read_workspace_file(&root, &p.rel_path) {
        Ok(v) => v,
        Err(e) => {
            record_conflict(db, id, &e).await?;
            return Err(e);
        }
    };
    if current_sha != p.base_sha256 {
        let msg = "本地文件在分析后已变更（哈希不匹配），已阻止覆盖，请重新分析";
        record_conflict(db, id, msg).await?;
        return Err(msg.into());
    }
    let raw_str = std::str::from_utf8(&raw_bytes).map_err(|_| "非 UTF-8 文件")?;
    if raw_str.matches(&p.old_text).count() != 1 {
        let msg = "替换片段在当前文件中未能唯一匹配，已阻止覆盖";
        record_conflict(db, id, msg).await?;
        return Err(msg.into());
    }
    let new_bytes = raw_str.replacen(&p.old_text, &p.new_text, 1).into_bytes();
    let applied_sha = sha256_hex(&new_bytes);

    let backup_path = write_backup(data_dir, p.id, &raw_bytes, &p.base_sha256)?;
    if atomic_write_and_verify(&target, &new_bytes).is_err() {
        let _ = fs::remove_file(&backup_path);
        return Err("写入失败，原文件未改动".into());
    }

    let mut tx = match db.begin().await {
        Ok(t) => t,
        Err(_) => {
            let _ = atomic_write_and_verify(&target, &raw_bytes);
            let _ = fs::remove_file(&backup_path);
            return Err("无法开启数据库事务，已回滚本地文件".into());
        }
    };
    let result: Result<()> = async {
        let changed = sqlx::query("UPDATE issues SET status='applied',review_by=0 WHERE id=? AND status='open'")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        if changed.rows_affected() != 1 {
            return Err("问题状态已变化，取消应用".to_string());
        }
        sqlx::query("UPDATE patches SET state='applied',applied_sha256=?,backup_path=?,applied_at=unixepoch() WHERE id=?")
            .bind(&applied_sha)
            .bind(&backup_path)
            .bind(p.id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;

        // 同一文件上的其它待确认补丁会落在变更后的基线上：标记需复核并记录来源，供撤销时恢复。
        let siblings: Vec<i64> = sqlx::query_scalar(
            "SELECT DISTINCT i.id FROM issues i JOIN patches p ON p.issue=i.id AND p.state='proposed' \
             WHERE i.workspace=? AND i.id<>? AND i.status='open' AND p.rel_path=?",
        )
        .bind(ws)
        .bind(id)
        .bind(&p.rel_path)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_err)?;
        for sid in siblings {
            sqlx::query("UPDATE issues SET status='needs_review',review_by=? WHERE id=? AND status='open'")
                .bind(id)
                .bind(sid)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
            add_event_tx(
                &mut tx,
                sid,
                "needs_review",
                &format!("问题 #{id} 应用了同一文件 {} 的补丁，需重新分析核对", p.rel_path),
            )
            .await?;
        }

        add_event_tx(
            &mut tx,
            id,
            "apply",
            &format!("已备份并应用到本地 {}（起始第 {} 行）", p.rel_path, p.start_line),
        )
        .await?;
        Ok(())
    }
    .await;

    if let Err(e) = result {
        drop(tx);
        let _ = atomic_write_and_verify(&target, &raw_bytes);
        let _ = fs::remove_file(&backup_path);
        return Err(format!("{e}（本地写入已回滚）"));
    }
    if tx.commit().await.is_err() {
        let _ = atomic_write_and_verify(&target, &raw_bytes);
        let _ = fs::remove_file(&backup_path);
        return Err("数据库提交失败，本地写入已回滚".into());
    }
    Ok(())
}

pub async fn undo(db: &SqlitePool, data_dir: &Path, id: i64) -> Result<()> {
    let (ws, status) = load_issue_ws_status(db, id).await?;
    if flow::transition(&status, "undo") != Some("open") {
        return Err(format!(
            "当前状态「{}」不允许撤销补丁",
            flow::label(&status)
        ));
    }
    let p = load_patch(db, id, "applied")
        .await?
        .ok_or("未找到处于已应用状态的补丁记录")?;
    let root = workspace_dir(db, ws).await?;
    let (target, current_sha, raw_bytes) = match read_workspace_file(&root, &p.rel_path) {
        Ok(v) => v,
        Err(e) => {
            record_conflict(db, id, &e).await?;
            return Err(e);
        }
    };
    if current_sha != p.applied_sha256 {
        let msg = "文件在应用补丁后又被修改，直接撤销会丢失后续改动，已阻止";
        record_conflict(db, id, msg).await?;
        return Err(msg.into());
    }
    let backup_root = data_dir.join("backups");
    let bpath = PathBuf::from(&p.backup_path);
    if p.backup_path.is_empty() || !bpath.starts_with(&backup_root) {
        let msg = "备份路径校验失败，已阻止撤销";
        record_conflict(db, id, msg).await?;
        return Err(msg.into());
    }
    let backup_bytes = match fs::read(&bpath) {
        Ok(b) => b,
        Err(_) => {
            record_conflict(db, id, "备份文件缺失，已阻止撤销").await?;
            return Err("备份文件缺失，无法撤销".into());
        }
    };
    if sha256_hex(&backup_bytes) != p.base_sha256 {
        let msg = "备份文件哈希校验失败，已阻止撤销以保护源码";
        record_conflict(db, id, msg).await?;
        return Err(msg.into());
    }
    atomic_write_and_verify(&target, &backup_bytes)?;

    let mut tx = db.begin().await.map_err(db_err)?;
    let result: Result<()> = async {
        let changed = sqlx::query("UPDATE issues SET status='open' WHERE id=? AND status=?")
            .bind(id)
            .bind(&status)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        if changed.rows_affected() != 1 {
            return Err("问题状态已变化，取消撤销".to_string());
        }
        sqlx::query("UPDATE patches SET state='proposed',applied_sha256='' WHERE id=?")
            .bind(p.id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        let restored: Vec<i64> =
            sqlx::query_scalar("SELECT id FROM issues WHERE status='needs_review' AND review_by=?")
                .bind(id)
                .fetch_all(&mut *tx)
                .await
                .map_err(db_err)?;
        for rid in restored {
            sqlx::query(
                "UPDATE issues SET status='open',review_by=0 WHERE id=? AND status='needs_review'",
            )
            .bind(rid)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
            add_event_tx(
                &mut tx,
                rid,
                "review_restored",
                &format!("问题 #{id} 撤销了同一文件的补丁，恢复为待确认"),
            )
            .await?;
        }
        add_event_tx(
            &mut tx,
            id,
            "undo",
            &format!("已从备份撤销 {} 的本地修改并恢复原文件", p.rel_path),
        )
        .await?;
        Ok(())
    }
    .await;

    if let Err(e) = result {
        drop(tx);
        let _ = atomic_write_and_verify(&target, &raw_bytes);
        return Err(format!("{e}（已尝试恢复撤销前文件）"));
    }
    if tx.commit().await.is_err() {
        let _ = atomic_write_and_verify(&target, &raw_bytes);
        return Err("数据库提交失败，已尝试恢复撤销前文件".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store;

    async fn setup_issue(dir: &std::path::Path) -> (SqlitePool, PathBuf, i64, PathBuf) {
        let db = store::connect(&dir.join("db.sqlite")).await.unwrap();
        let root = dir.join("src-root");
        fs::create_dir_all(&root).unwrap();
        let log = dir.join("app.log");
        fs::write(&log, "ERROR x\n").unwrap();
        sqlx::query("INSERT INTO workspaces(name,dir,log_path) VALUES(?,?,?)")
            .bind("w")
            .bind(root.to_str().unwrap())
            .bind(log.to_str().unwrap())
            .execute(&db)
            .await
            .unwrap();
        (db, root, 1, dir.join("data"))
    }

    async fn insert_issue_with_patch(
        db: &SqlitePool,
        tag: &str,
        rel: &str,
        old: &str,
        new: &str,
    ) -> i64 {
        let dir: String = sqlx::query_scalar("SELECT dir FROM workspaces WHERE id=1")
            .fetch_one(db)
            .await
            .unwrap();
        let raw = fs::read(PathBuf::from(dir).join(rel)).unwrap();
        let base_sha = sha256_hex(&raw);
        let r = sqlx::query("INSERT INTO issues(workspace,fingerprint,evidence,count,last_seen,first_seen,status) VALUES(1,?, 'err',1,1,1,'open')")
            .bind(format!("fp-{tag}"))
            .execute(db)
            .await
            .unwrap();
        let iid = r.last_insert_rowid();
        sqlx::query("INSERT INTO patches(issue,rel_path,old_text,new_text,base_sha256,start_line,state) VALUES(?,?,?,?,?,1,'proposed')")
            .bind(iid)
            .bind(rel)
            .bind(old)
            .bind(new)
            .bind(&base_sha)
            .execute(db)
            .await
            .unwrap();
        iid
    }

    #[tokio::test]
    async fn apply_undo_roundtrip_and_same_file_conflict_recovery() {
        let tmp = tempfile::tempdir().unwrap();
        let (db, root, _w, data) = setup_issue(tmp.path()).await;
        let rel = "src/a.rs";
        fs::create_dir_all(root.join("src")).unwrap();
        let original = "fn a() {\n    1 + 1\n}\n";
        fs::write(root.join(rel), original).unwrap();

        let id_a = insert_issue_with_patch(&db, "a", rel, "    1 + 1", "    1 + 2").await;
        let id_b = insert_issue_with_patch(&db, "b", rel, "    1 + 1", "    2 + 2").await;

        apply(&db, &data, id_a).await.unwrap();
        assert_eq!(
            fs::read_to_string(root.join(rel)).unwrap(),
            "fn a() {\n    1 + 2\n}\n"
        );
        assert_eq!(load_issue_ws_status(&db, id_a).await.unwrap().1, "applied");
        assert_eq!(
            load_issue_ws_status(&db, id_b).await.unwrap().1,
            "needs_review"
        );

        assert!(apply(&db, &data, id_b).await.is_err());

        undo(&db, &data, id_a).await.unwrap();
        assert_eq!(fs::read_to_string(root.join(rel)).unwrap(), original);
        assert_eq!(load_issue_ws_status(&db, id_a).await.unwrap().1, "open");
        assert_eq!(load_issue_ws_status(&db, id_b).await.unwrap().1, "open");
        apply(&db, &data, id_a).await.unwrap();
        assert_eq!(
            fs::read_to_string(root.join(rel)).unwrap(),
            "fn a() {\n    1 + 2\n}\n"
        );
    }

    #[tokio::test]
    async fn external_change_blocks_apply_and_undo_and_keeps_conflict_event() {
        let tmp = tempfile::tempdir().unwrap();
        let (db, root, _w, data) = setup_issue(tmp.path()).await;
        fs::write(root.join("a.rs"), "let x = 1;\n").unwrap();
        let id = insert_issue_with_patch(&db, "c", "a.rs", "let x = 1;", "let x = 2;").await;

        // 外部改动后 apply 被拒绝且原文件不被覆盖
        fs::write(root.join("a.rs"), "let x = 99;\n").unwrap();
        assert!(apply(&db, &data, id).await.is_err());
        assert_eq!(
            fs::read_to_string(root.join("a.rs")).unwrap(),
            "let x = 99;\n"
        );
        assert_eq!(load_issue_ws_status(&db, id).await.unwrap().1, "open");
        let conflicts: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM issue_events WHERE issue=? AND kind='conflict'",
        )
        .bind(id)
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(conflicts, 1);

        // 重新对齐基线后应用，再在应用后外部改动 → undo 被拒绝且不覆盖新改动
        fs::write(root.join("a.rs"), "let x = 1;\n").unwrap();
        apply(&db, &data, id).await.unwrap();
        fs::write(root.join("a.rs"), "let x = 555;\n").unwrap();
        assert!(undo(&db, &data, id).await.is_err());
        assert_eq!(
            fs::read_to_string(root.join("a.rs")).unwrap(),
            "let x = 555;\n"
        );
        assert_eq!(load_issue_ws_status(&db, id).await.unwrap().1, "applied");
    }

    #[tokio::test]
    async fn traversal_and_outside_workspace_target_never_written() {
        let tmp = tempfile::tempdir().unwrap();
        let (db, _root, _w, data) = setup_issue(tmp.path()).await;
        let outside = tmp.path().join("outside.txt");
        fs::write(&outside, "keep me\n").unwrap();
        let id = insert_issue_with_patch(&db, "d", "../outside.txt", "keep me", "hacked").await;
        assert!(apply(&db, &data, id).await.is_err());
        assert_eq!(fs::read_to_string(&outside).unwrap(), "keep me\n");
    }
}
