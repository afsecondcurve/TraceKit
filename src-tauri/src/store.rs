use crate::{
    flow,
    logs::{self, sha256_hex},
    model, source,
};
use serde_json::{json, Value};
use sqlx::{
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
    Row, SqlitePool,
};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};

pub type Result<T> = std::result::Result<T, String>;
pub const SCHEMA_VERSION: i64 = 1;

pub fn db_err(e: sqlx::Error) -> String {
    if e.as_database_error()
        .is_some_and(|e| e.is_unique_violation())
    {
        "工作区名称已存在"
    } else {
        "本地数据库操作失败"
    }
    .to_string()
}

pub async fn connect(path: &Path) -> Result<SqlitePool> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .foreign_keys(true)
        .create_if_missing(true);
    let db = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .map_err(db_err)?;
    migrate(&db).await?;
    Ok(db)
}

async fn migrate(db: &SqlitePool) -> Result<()> {
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(db)
        .await
        .map_err(db_err)?;
    if version > SCHEMA_VERSION {
        return Err("数据库由更新版本的 TraceKit 创建，请升级应用后再打开".into());
    }
    if version == SCHEMA_VERSION {
        return Ok(());
    }
    let has_workspaces: Option<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type='table' AND name='workspaces'",
    )
    .fetch_optional(db)
    .await
    .map_err(db_err)?;
    let mut tx = db.begin().await.map_err(db_err)?;
    if has_workspaces.is_none() {
        sqlx::raw_sql(include_str!("schema.sql"))
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
    } else {
        sqlx::raw_sql(include_str!("migrate_v0.sql"))
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
    }
    sqlx::query("PRAGMA user_version = 1")
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    Ok(())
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

pub async fn workspaces(db: &SqlitePool) -> Result<Vec<Value>> {
    let mut out = vec![];
    let ws_rows =
        sqlx::query("SELECT id,name,dir,log_path,last_scan_complete FROM workspaces ORDER BY id")
            .fetch_all(db)
            .await
            .map_err(db_err)?;

    for w in ws_rows {
        let id: i64 = w.get(0);
        let mut patch_map: HashMap<i64, Value> = HashMap::new();
        let patch_rows = sqlx::query(
            "SELECT id,issue,state,rel_path,start_line,old_text,new_text FROM patches \
             WHERE state IN ('proposed','applied') AND issue IN (SELECT id FROM issues WHERE workspace=?) \
             ORDER BY id DESC",
        )
        .bind(id)
        .fetch_all(db)
        .await
        .map_err(db_err)?;
        for p in patch_rows {
            let issue_id: i64 = p.get(1);
            patch_map.entry(issue_id).or_insert(json!({
                "id": p.get::<i64, _>(0),
                "state": p.get::<String, _>(2),
                "relPath": p.get::<String, _>(3),
                "startLine": p.get::<i64, _>(4),
                "oldText": p.get::<String, _>(5),
                "newText": p.get::<String, _>(6),
            }));
        }

        let issue_rows = sqlx::query(
            "SELECT id,evidence,context_logs,count,log_time,first_seen,last_seen,status,analysis,analysis_meta \
             FROM issues WHERE workspace=? ORDER BY last_seen DESC,id DESC",
        )
        .bind(id)
        .fetch_all(db)
        .await
        .map_err(db_err)?;
        let mut issues = Vec::with_capacity(issue_rows.len());
        for r in issue_rows {
            let issue_id: i64 = r.get(0);
            let text: String = r.get(1);
            let status: String = r.get(7);
            let meta_str: String = r.get(9);
            let meta: Value = serde_json::from_str(&meta_str).unwrap_or_else(|_| json!({}));
            let title: String = text.chars().take(100).collect();
            let patch = patch_map.get(&issue_id).cloned().unwrap_or(Value::Null);
            issues.push(json!({
                "id": issue_id,
                "title": title,
                "evidence": text,
                "contextLogs": r.get::<String, _>(2),
                "count": r.get::<i64, _>(3),
                "logTime": r.get::<String, _>(4),
                "firstSeen": r.get::<i64, _>(5),
                "lastSeen": r.get::<i64, _>(6),
                "status": status,
                "statusLabel": flow::label(&status),
                "analysis": r.get::<String, _>(8),
                "rootCause": meta.get("rootCause").and_then(Value::as_str).unwrap_or(""),
                "confidence": meta.get("confidence").and_then(Value::as_i64),
                "suggestions": meta.get("suggestions").cloned().unwrap_or_else(|| json!([])),
                "verification": meta.get("verification").and_then(Value::as_str).unwrap_or(""),
                "patchError": meta.get("patchError").and_then(Value::as_str).unwrap_or(""),
                "contextHash": meta.get("contextHash").and_then(Value::as_str).unwrap_or(""),
                "hasPatch": !patch.is_null(),
                "patch": patch,
            }));
        }
        let history = sqlx::query(
            "SELECT time,summary,complete FROM runs WHERE workspace=? ORDER BY id DESC LIMIT 100",
        )
        .bind(id)
        .fetch_all(db)
        .await
        .map_err(db_err)?
        .into_iter()
        .map(|r| {
            json!({
                "time": r.get::<i64, _>(0),
                "summary": r.get::<String, _>(1),
                "complete": r.get::<i64, _>(2) != 0,
            })
        })
        .collect::<Vec<_>>();
        out.push(json!({
            "id": id,
            "name": w.get::<String, _>(1),
            "dir": w.get::<String, _>(2),
            "logPath": w.get::<String, _>(3),
            "lastScanComplete": w.get::<i64, _>(4) != 0,
            "issues": issues,
            "history": history,
        }));
    }
    Ok(out)
}

pub async fn list_events(db: &SqlitePool, issue_id: i64) -> Result<Value> {
    let rows = sqlx::query(
        "SELECT id,time,kind,detail FROM issue_events WHERE issue=? ORDER BY id DESC LIMIT 100",
    )
    .bind(issue_id)
    .fetch_all(db)
    .await
    .map_err(db_err)?;
    Ok(Value::Array(
        rows.into_iter()
            .map(|r| {
                json!({
                    "id": r.get::<i64, _>(0),
                    "time": r.get::<i64, _>(1),
                    "kind": r.get::<String, _>(2),
                    "detail": r.get::<String, _>(3),
                })
            })
            .collect(),
    ))
}

pub async fn transition_issue(db: &SqlitePool, id: i64, action: &str) -> Result<()> {
    let row = sqlx::query("SELECT status,count FROM issues WHERE id=?")
        .bind(id)
        .fetch_one(db)
        .await
        .map_err(db_err)?;
    let status: String = row.get(0);
    let count: i64 = row.get(1);
    let target = flow::transition(&status, action)
        .ok_or_else(|| format!("当前状态「{}」不允许执行该操作", flow::label(&status)))?;

    let mut tx = db.begin().await.map_err(db_err)?;
    let changed = if action == "verify" {
        sqlx::query("UPDATE issues SET status=?,verify_count=? WHERE id=? AND status=?")
            .bind(target)
            .bind(count)
            .bind(id)
            .bind(&status)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?
    } else if action == "reopen" {
        sqlx::query("UPDATE issues SET status=?,review_by=0 WHERE id=? AND status=?")
            .bind(target)
            .bind(id)
            .bind(&status)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?
    } else {
        sqlx::query("UPDATE issues SET status=? WHERE id=? AND status=?")
            .bind(target)
            .bind(id)
            .bind(&status)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?
    };
    if changed.rows_affected() != 1 {
        return Err("问题状态已变化，请刷新后重试".into());
    }
    let detail = match action {
        "verify" => "已确认部署到目标环境，开始日志验证".to_string(),
        "close" => "人工确认已解决".to_string(),
        "still_present" => "人工反馈问题仍存在，转为复发".to_string(),
        "ignore" => "已忽略该问题（新日志仍会计数但不自动改状态）".to_string(),
        "reopen" => "已重新打开为待确认".to_string(),
        _ => format!("状态变为「{}」", flow::label(target)),
    };
    add_event_tx(&mut tx, id, action, &detail).await?;
    tx.commit().await.map_err(db_err)
}

pub async fn ingest(db: &SqlitePool, id: i64) -> Result<()> {
    let row = sqlx::query(
        "SELECT log_path,cursor,anchor,high_water,generation,file_id FROM workspaces WHERE id=?",
    )
    .bind(id)
    .fetch_optional(db)
    .await
    .map_err(db_err)?
    .ok_or("工作区不存在")?;
    let path: String = row.get(0);
    let offset: i64 = row.get(1);
    let anchor_stored: String = row.get(2);
    let high_water: i64 = row.get(3);
    let generation: i64 = row.get(4);
    let file_id_stored: String = row.get(5);

    let anchor_clone = anchor_stored.clone();
    let batch = tokio::task::spawn_blocking(move || {
        logs::scan_file(Path::new(&path), offset as u64, &anchor_clone)
    })
    .await
    .map_err(|_| "日志任务中断")?;
    let Ok(batch) = batch else {
        sqlx::query("INSERT INTO runs(workspace,summary,complete) VALUES(?,'扫描失败：文件不可读或单行超过 8 MiB',0)")
            .bind(id)
            .execute(db)
            .await
            .map_err(db_err)?;
        return Err("日志读取失败，请检查路径、权限和单行大小".into());
    };

    let shrunk = offset > 0
        && (batch.meta_len < offset as u64 || (batch.start == 0 && batch.offset < offset as u64));
    let file_replaced = offset > 0
        && !file_id_stored.is_empty()
        && !batch.file_id.is_empty()
        && batch.file_id != file_id_stored;
    let reset_gen = shrunk || file_replaced;
    let next_gen = if reset_gen {
        generation + 1
    } else {
        generation
    };
    let prev_high_water = high_water;
    let start_high_water = if reset_gen { 0 } else { high_water };
    let final_high_water = if reset_gen {
        batch.offset as i64
    } else {
        high_water.max(batch.offset as i64)
    };

    // 每组批内首次携带的元数据（text/context/log_time），供被去重跳过后仍有新增命中的分组取用。
    let mut group_meta: HashMap<String, (String, String, String)> = HashMap::new();
    for e in &batch.entries {
        group_meta
            .entry(e.fingerprint.clone())
            .or_insert_with(|| (e.text.clone(), e.log_time.clone(), e.context_logs.clone()));
    }

    let mut tx = db.begin().await.map_err(db_err)?;
    let summary = run_ingest_tx(
        &mut tx,
        id,
        next_gen,
        reset_gen,
        start_high_water,
        prev_high_water,
        &group_meta,
        &batch,
    )
    .await?;

    let changed = sqlx::query(
        "UPDATE workspaces SET cursor=?,anchor=?,file_id=?,high_water=?,generation=?,last_scan_complete=? \
         WHERE id=? AND cursor=?",
    )
    .bind(batch.offset as i64)
    .bind(&batch.anchor)
    .bind(&batch.file_id)
    .bind(final_high_water)
    .bind(next_gen)
    .bind(if batch.complete { 1 } else { 0 })
    .bind(id)
    .bind(offset)
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    if changed.rows_affected() != 1 {
        return Err("扫描基线变化，请重试".into());
    }
    sqlx::query("INSERT INTO runs(workspace,summary,complete) VALUES(?,?,?)")
        .bind(id)
        .bind(&summary)
        .bind(if batch.complete { 1 } else { 0 })
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    tx.commit().await.map_err(db_err)
}

async fn run_ingest_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    ws: i64,
    generation: i64,
    reset_gen: bool,
    start_high_water: i64,
    prev_high_water: i64,
    group_meta: &HashMap<String, (String, String, String)>,
    batch: &logs::Batch,
) -> Result<String> {
    let mut running_hw = start_high_water;
    let mut new_counts: BTreeMap<String, i64> = BTreeMap::new();
    let mut skipped_duplicates: i64 = 0;

    for e in &batch.entries {
        let end_off = e.end_offset as i64;
        let mut is_new = end_off > running_hw;
        if is_new && reset_gen && end_off <= prev_high_water {
            // 跨代次（日志轮转/截断重读）时，前缀区域内哈希完全相同的行视为搬移过来的旧日志。
            let exists: Option<i64> = sqlx::query_scalar(
                "SELECT 1 FROM seen_events WHERE workspace=? AND line_hash=? LIMIT 1",
            )
            .bind(ws)
            .bind(&e.line_hash)
            .fetch_optional(&mut **tx)
            .await
            .map_err(db_err)?;
            if exists.is_some() {
                is_new = false;
            }
        }
        running_hw = running_hw.max(end_off);
        if !is_new {
            skipped_duplicates += 1;
            continue;
        }
        sqlx::query("INSERT OR IGNORE INTO seen_events(workspace,generation,end_offset,line_hash) VALUES(?,?,?,?)")
            .bind(ws)
            .bind(generation)
            .bind(end_off)
            .bind(&e.line_hash)
            .execute(&mut **tx)
            .await
            .map_err(db_err)?;
        *new_counts.entry(e.fingerprint.clone()).or_insert(0) += 1;
    }

    let total_new: i64 = new_counts.values().sum();
    for (fp, new_count) in &new_counts {
        let meta = group_meta.get(fp).cloned().unwrap_or_default();
        let existing =
            sqlx::query("SELECT id,status,count FROM issues WHERE workspace=? AND fingerprint=?")
                .bind(ws)
                .bind(fp)
                .fetch_optional(&mut **tx)
                .await
                .map_err(db_err)?;
        match existing {
            Some(r) => {
                let issue_id: i64 = r.get(0);
                let old_status: String = r.get(1);
                let old_count: i64 = r.get(2);
                let next_status = flow::on_new_occurrences(&old_status);
                if meta.0.is_empty() {
                    sqlx::query(
                        "UPDATE issues SET count=count+?,last_seen=unixepoch(),status=?,review_by=CASE WHEN ?='regressed' THEN 0 ELSE review_by END WHERE id=?",
                    )
                    .bind(*new_count)
                    .bind(next_status)
                    .bind(next_status)
                    .bind(issue_id)
                    .execute(&mut **tx)
                    .await
                    .map_err(db_err)?;
                } else {
                    sqlx::query(
                        "UPDATE issues SET count=count+?,last_seen=unixepoch(),evidence=?,context_logs=CASE WHEN ?<>'' THEN ? ELSE context_logs END,log_time=CASE WHEN ?<>'' THEN ? ELSE log_time END,status=?,review_by=CASE WHEN ?='regressed' THEN 0 ELSE review_by END WHERE id=?",
                    )
                    .bind(*new_count)
                    .bind(&meta.0)
                    .bind(&meta.2)
                    .bind(&meta.2)
                    .bind(&meta.1)
                    .bind(&meta.1)
                    .bind(next_status)
                    .bind(next_status)
                    .bind(issue_id)
                    .execute(&mut **tx)
                    .await
                    .map_err(db_err)?;
                }
                if next_status != old_status {
                    add_event_tx(
                        tx,
                        issue_id,
                        "recur",
                        &format!(
                            "日志再次出现同类异常（新增 {new_count} 次），状态由「{}」变为「{}」",
                            flow::label(&old_status),
                            flow::label(next_status)
                        ),
                    )
                    .await?;
                } else {
                    add_event_tx(
                        tx,
                        issue_id,
                        "scan",
                        &format!(
                            "日志新增 {new_count} 次（累计 {} 次）",
                            old_count + new_count
                        ),
                    )
                    .await?;
                }
            }
            None => {
                let res = sqlx::query(
                    "INSERT INTO issues(workspace,fingerprint,evidence,context_logs,count,log_time,first_seen,last_seen,status) \
                     VALUES(?,?,?,?,?, ?, unixepoch(), unixepoch(), 'open')",
                )
                .bind(ws)
                .bind(fp)
                .bind(&meta.0)
                .bind(&meta.2)
                .bind(*new_count)
                .bind(&meta.1)
                .execute(&mut **tx)
                .await
                .map_err(db_err)?;
                add_event_tx(
                    tx,
                    res.last_insert_rowid(),
                    "scan",
                    &format!("首次发现异常，本批 {new_count} 次"),
                )
                .await?;
            }
        }
    }

    let mut promoted: i64 = 0;
    if batch.complete {
        let verifying_rows: Vec<i64> = sqlx::query_scalar(
            "SELECT id FROM issues WHERE workspace=? AND status='verifying' AND count=verify_count",
        )
        .bind(ws)
        .fetch_all(&mut **tx)
        .await
        .map_err(db_err)?;
        for iid in verifying_rows {
            let changed = sqlx::query(
                "UPDATE issues SET status='likely_resolved' WHERE id=? AND status='verifying' AND count=verify_count",
            )
            .bind(iid)
            .execute(&mut **tx)
            .await
            .map_err(db_err)?;
            if changed.rows_affected() == 1 {
                add_event_tx(
                    tx,
                    iid,
                    "likely",
                    "完整扫描至文件末尾未发现新的同类异常，已转为疑似解决（待人工确认）",
                )
                .await?;
                promoted += 1;
            }
        }
    }

    let mut summary = format!(
        "本批新增 {total_new} 条异常 · 涉及 {} 个问题组 · 去重跳过 {skipped_duplicates} 条重复行 · 已读至 {} 字节{}",
        new_counts.len(),
        batch.offset,
        batch.notice
    );
    if reset_gen {
        summary.push_str(" · 检测到日志轮换/截断，已按新代次去重");
    }
    if !batch.complete {
        summary.push_str(" · 扫描未完整到文件尾，暂不推进待验证问题");
    } else if promoted > 0 {
        summary.push_str(&format!(" · {promoted} 个待验证问题转为疑似解决"));
    }
    Ok(summary)
}

struct ContextBundle {
    context_hash: String,
    analysis_key: String,
    evidence: String,
    context_logs: String,
    snippets: Vec<source::SourceSnippet>,
    warnings: Vec<String>,
    raw_files: HashMap<String, String>,
}

async fn load_context(db: &SqlitePool, id: i64) -> Result<ContextBundle> {
    let row = sqlx::query("SELECT workspace,evidence,context_logs FROM issues WHERE id=?")
        .bind(id)
        .fetch_optional(db)
        .await
        .map_err(db_err)?
        .ok_or("问题不存在")?;
    let ws: i64 = row.get(0);
    let evidence: String = row.get(1);
    let context_logs: String = row.get(2);
    let dir: String = sqlx::query_scalar("SELECT dir FROM workspaces WHERE id=?")
        .bind(ws)
        .fetch_one(db)
        .await
        .map_err(db_err)?;

    let ev_clone = evidence.clone();
    let ctx_clone = context_logs.clone();
    let root = PathBuf::from(dir);
    let collected =
        tokio::task::spawn_blocking(move || source::collect(&root, &ev_clone, &ctx_clone))
            .await
            .map_err(|_| "源码上下文读取任务中断")?;

    let log_part = format!("{evidence}\n{context_logs}");
    let ctx_hash = source::context_hash(&log_part, &collected.snippets);
    let (gateway, model_name) = model::settings(db).await?;
    let analysis_key = sha256_hex(format!("{ctx_hash}\n{gateway}\n{model_name}").as_bytes());

    Ok(ContextBundle {
        context_hash: ctx_hash,
        analysis_key,
        evidence,
        context_logs,
        snippets: collected.snippets,
        warnings: collected.warnings,
        raw_files: collected.raw_files,
    })
}

pub async fn context_view(db: &SqlitePool, id: i64) -> Result<Value> {
    let c = load_context(db, id).await?;
    Ok(json!({
        "id": id,
        "evidence": c.evidence,
        "contextLogs": c.context_logs,
        "source": c.snippets,
        "warnings": c.warnings,
        "contextHash": c.context_hash,
        "analysisKey": c.analysis_key,
        "hasSource": !c.snippets.is_empty(),
    }))
}

async fn record_analysis_failure(
    db: &SqlitePool,
    id: i64,
    old_status: &str,
    reason: &str,
) -> Result<()> {
    let next = flow::on_analysis_failure(old_status);
    let mut tx = db.begin().await.map_err(db_err)?;
    sqlx::query("UPDATE issues SET status=?,analysis_key='' WHERE id=?")
        .bind(next)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    let short: String = reason.chars().take(200).collect();
    add_event_tx(
        &mut tx,
        id,
        "analysis_failed",
        &format!("AI 分析失败：{short}（未修改本地代码）"),
    )
    .await?;
    tx.commit().await.map_err(db_err)
}

pub async fn analyze(db: &SqlitePool, id: i64, context_hash: &str, force: bool) -> Result<Value> {
    let row = sqlx::query("SELECT status,analysis,analysis_key FROM issues WHERE id=?")
        .bind(id)
        .fetch_optional(db)
        .await
        .map_err(db_err)?
        .ok_or("问题不存在")?;
    let status: String = row.get(0);
    let stored_analysis: String = row.get(1);
    let stored_key: String = row.get(2);

    if !flow::can_analyze(&status) {
        return Err(format!(
            "当前状态「{}」不可发起 AI 分析",
            flow::label(&status)
        ));
    }
    let (gateway, model_name) = model::settings(db).await?;
    if gateway.trim().is_empty() {
        return Err("请先在全局设置中配置 AI 网关地址".into());
    }

    let c = load_context(db, id).await?;
    if c.context_hash != context_hash {
        return Err("日志证据或源码上下文在预览后已变化，请刷新预览后再分析".into());
    }
    if !force
        && !stored_analysis.is_empty()
        && !stored_key.is_empty()
        && stored_key == c.analysis_key
    {
        return Ok(json!({
            "cached": true,
            "hasPatch": sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM patches WHERE issue=? AND state='proposed'")
                .bind(id)
                .fetch_one(db)
                .await
                .map_err(db_err)? > 0,
            "message": "日志与源码上下文未变化，已复用上次分析结果（如需换方案请点击「强制重新分析（换方案）」）"
        }));
    }

    let api_key = model::key(&gateway)?;
    let user_msg =
        model::build_user_message(&c.evidence, &c.context_logs, &c.snippets, &c.warnings);
    let raw_content = match model::call_gateway(&gateway, &model_name, api_key, &user_msg).await {
        Ok(s) => s,
        Err(e) => {
            record_analysis_failure(db, id, &status, &e).await?;
            return Err(e);
        }
    };
    let analysis = match model::parse_output(&raw_content, &c.snippets, &c.raw_files) {
        Ok(a) => a,
        Err(e) => {
            record_analysis_failure(db, id, &status, &format!("模型未返回有效 JSON：{e}")).await?;
            return Err(format!("模型未返回有效 JSON：{e}"));
        }
    };

    let mut meta_value =
        serde_json::to_value(&analysis.meta).map_err(|_| "序列化分析元数据失败")?;
    meta_value["contextHash"] = json!(c.context_hash);
    meta_value["model"] = json!(model_name);
    let meta_str = meta_value.to_string();
    let has_patch = analysis.patch.is_some();

    let mut tx = db.begin().await.map_err(db_err)?;
    sqlx::query("UPDATE patches SET state='superseded' WHERE issue=? AND state='proposed'")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    let updated = sqlx::query(
        "UPDATE issues SET status='open',review_by=0,analysis=?,analysis_meta=?,analysis_key=? WHERE id=? AND status=?",
    )
    .bind(&analysis.summary)
    .bind(&meta_str)
    .bind(&c.analysis_key)
    .bind(id)
    .bind(&status)
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    if updated.rows_affected() != 1 {
        return Err("问题状态在分析期间已变化，结果未落库".into());
    }

    let event_detail = if let Some(p) = &analysis.patch {
        let base_sha = sha256_hex(
            c.raw_files
                .get(&p.path)
                .map(|s| s.as_bytes())
                .unwrap_or(&[]),
        );
        sqlx::query("INSERT INTO patches(issue,rel_path,old_text,new_text,base_sha256,start_line,state) VALUES(?,?,?,?,?,?,'proposed')")
            .bind(id)
            .bind(&p.path)
            .bind(&p.old_text)
            .bind(&p.new_text)
            .bind(base_sha)
            .bind(p.start_line)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        format!(
            "AI 分析完成（置信度 {}%），已生成 {} 的修复补丁，待审阅",
            analysis.meta.confidence, p.path
        )
    } else if !analysis.meta.patch_error.is_empty() {
        format!(
            "AI 分析完成（置信度 {}%），未生成可用补丁：{}",
            analysis.meta.confidence, analysis.meta.patch_error
        )
    } else {
        format!(
            "AI 分析完成（置信度 {}%），模型未提供补丁",
            analysis.meta.confidence
        )
    };
    add_event_tx(&mut tx, id, "analyze", &event_detail).await?;
    tx.commit().await.map_err(db_err)?;

    let message = if has_patch {
        "分析完成，已生成可审阅的修复方案"
    } else {
        "分析完成，未生成自动补丁（可查看根因说明后重新分析）"
    };
    Ok(json!({"cached": false, "hasPatch": has_patch, "message": message}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patching;
    use std::fs;
    use std::sync::atomic::Ordering;

    async fn setup_env(dir: &std::path::Path) -> (SqlitePool, PathBuf, PathBuf, PathBuf) {
        let db_path = dir.join("tracekit.db");
        let root = dir.join("project");
        fs::create_dir_all(root.join("src")).unwrap();
        let log_path = dir.join("app.log");
        fs::write(&log_path, "").unwrap();
        let data_dir = dir.join("appdata");
        fs::create_dir_all(&data_dir).unwrap();
        let db = connect(&db_path).await.unwrap();
        sqlx::query("INSERT INTO workspaces(name,dir,log_path) VALUES(?,?,?)")
            .bind("demo")
            .bind(root.to_str().unwrap())
            .bind(log_path.to_str().unwrap())
            .execute(&db)
            .await
            .unwrap();
        (db, root, log_path, data_dir)
    }

    #[tokio::test]
    async fn durable_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        let log = dir.path().join("foo.log");
        std::fs::write(&log, "ERROR User 34 missing\n").unwrap();
        let db = connect(&path).await.unwrap();
        sqlx::query("INSERT INTO workspaces(name,dir,log_path) VALUES('demo','.',?)")
            .bind(log.to_str().unwrap())
            .execute(&db)
            .await
            .unwrap();
        ingest(&db, 1).await.unwrap();
        db.close().await;
        let db = connect(&path).await.unwrap();
        ingest(&db, 1).await.unwrap();
        let w = workspaces(&db).await.unwrap();
        assert_eq!(w[0]["issues"][0]["count"], 1);
        assert_eq!(w[0]["history"].as_array().unwrap().len(), 2);
        std::fs::write(&log, "ERROR User 34 missing\nERROR User 38 missing\n").unwrap();
        ingest(&db, 1).await.unwrap();
        assert_eq!(workspaces(&db).await.unwrap()[0]["issues"][0]["count"], 2);
    }

    #[tokio::test]
    async fn migration_from_legacy_v0_is_lossless_and_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("legacy.db");
        let db = connect_raw_only(&db_path).await;
        sqlx::raw_sql(
            "CREATE TABLE workspaces(id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL UNIQUE, dir TEXT NOT NULL, log_path TEXT NOT NULL, cursor INTEGER NOT NULL DEFAULT 0, anchor TEXT NOT NULL DEFAULT '');
             CREATE TABLE issues(id INTEGER PRIMARY KEY AUTOINCREMENT, workspace INTEGER NOT NULL REFERENCES workspaces ON DELETE CASCADE, fingerprint TEXT NOT NULL, evidence TEXT NOT NULL, count INTEGER NOT NULL, last_seen INTEGER NOT NULL, resolved INTEGER NOT NULL DEFAULT 0, analysis TEXT NOT NULL DEFAULT '', UNIQUE(workspace,fingerprint));
             CREATE TABLE runs(id INTEGER PRIMARY KEY, workspace INTEGER NOT NULL REFERENCES workspaces ON DELETE CASCADE, time INTEGER NOT NULL DEFAULT (unixepoch()), summary TEXT NOT NULL);
             CREATE TABLE settings(id INTEGER PRIMARY KEY CHECK(id=1),gateway TEXT NOT NULL, model TEXT NOT NULL);
             INSERT OR IGNORE INTO settings VALUES(1,'','');
             INSERT INTO workspaces(name,dir,log_path,cursor,anchor) VALUES('w','/tmp','/tmp/a.log',123,'abc');
             INSERT INTO issues(workspace,fingerprint,evidence,count,last_seen,resolved,analysis) VALUES(1,'f1','err1',5,1000,0,'old analysis');
             INSERT INTO issues(workspace,fingerprint,evidence,count,last_seen,resolved,analysis) VALUES(1,'f2','err2',2,1001,1,'');",
        )
        .execute(&db)
        .await
        .unwrap();
        db.close().await;

        let migrated = connect(&db_path).await.unwrap();
        let v: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&migrated)
            .await
            .unwrap();
        assert_eq!(v, 1);
        let hw: i64 = sqlx::query_scalar("SELECT high_water FROM workspaces WHERE id=1")
            .fetch_one(&migrated)
            .await
            .unwrap();
        assert_eq!(hw, 123);
        let rows: Vec<(String, i64, i64, String)> =
            sqlx::query_as("SELECT status,first_seen,last_seen,analysis FROM issues ORDER BY id")
                .fetch_all(&migrated)
                .await
                .unwrap();
        assert_eq!(rows[0].0, "open");
        assert_eq!(rows[1].0, "resolved");
        assert_eq!(rows[0].1, 1000);
        assert_eq!(rows[0].3, "old analysis");
        let events_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM issue_events")
            .fetch_one(&migrated)
            .await
            .unwrap();
        assert_eq!(events_before, 2);
        migrated.close().await;

        let reopened = connect(&db_path).await.unwrap();
        let events_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM issue_events")
            .fetch_one(&reopened)
            .await
            .unwrap();
        assert_eq!(events_after, 2);
    }

    async fn connect_raw_only(path: &Path) -> SqlitePool {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .foreign_keys(true)
            .create_if_missing(true);
        SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn dedup_handles_partial_tail_and_anchor_rewrite_without_recount() {
        let tmp = tempfile::tempdir().unwrap();
        let (db, _root, log, _data) = setup_env(tmp.path()).await;
        let s1 = "[2026-12-31 10:00:00] ERROR User 1 missing\n";
        fs::write(&log, s1).unwrap();
        ingest(&db, 1).await.unwrap();
        let iid: i64 = sqlx::query_scalar("SELECT id FROM issues WHERE workspace=1")
            .fetch_one(&db)
            .await
            .unwrap();
        sqlx::query("UPDATE issues SET status='resolved' WHERE id=?")
            .bind(iid)
            .execute(&db)
            .await
            .unwrap();

        // 未换行尾行不被消费也不计数
        let tail_part = "[2026-12-31 10:01:00] ERROR User";
        fs::write(&log, format!("{s1}{tail_part}")).unwrap();
        ingest(&db, 1).await.unwrap();
        let (cnt, st): (i64, String) = sqlx::query_as("SELECT count,status FROM issues WHERE id=?")
            .bind(iid)
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(cnt, 1);
        assert_eq!(st, "resolved");
        let complete_flag: i64 =
            sqlx::query_scalar("SELECT last_scan_complete FROM workspaces WHERE id=1")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(complete_flag, 0);

        // 修改游标前 512 字节内的历史行导致锚点失配从头重读，并补全尾行 + 追加新行
        let mut edited_head = s1.to_string();
        edited_head.replace_range(16..17, "5"); // 10:00:00 -> 10:05:00 等长改分钟位使 anchor 失配
        assert_eq!(edited_head.len(), s1.len());
        let rest = " 9 missing\n[2026-12-31 10:02:00] ERROR User 2 missing\n";
        fs::write(&log, format!("{edited_head}{tail_part}{rest}")).unwrap();
        ingest(&db, 1).await.unwrap();

        let (cnt2, st2): (i64, String) =
            sqlx::query_as("SELECT count,status FROM issues WHERE id=?")
                .bind(iid)
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(cnt2, 3, "旧行重读不得重复计数；只有两条新发生的异常计数");
        assert_eq!(st2, "regressed");
        let summary: String =
            sqlx::query_scalar("SELECT summary FROM runs ORDER BY id DESC LIMIT 1")
                .fetch_one(&db)
                .await
                .unwrap();
        assert!(summary.contains("去重跳过 1"), "summary={summary}");
        assert!(summary.contains("仍有未读日志") == false, "{summary}");
    }

    #[tokio::test]
    async fn rotation_overlap_dedups_carried_over_lines() {
        let tmp = tempfile::tempdir().unwrap();
        let (db, _root, log, _data) = setup_env(tmp.path()).await;
        let l1 = "[2026-12-31 10:00:00] ERROR db 123456789012345 timeout\n";
        let l2 = "[2026-12-31 10:00:01] ERROR db 9 timeout\n";
        fs::write(&log, format!("{l1}{l2}")).unwrap();
        ingest(&db, 1).await.unwrap();
        let iid: i64 = sqlx::query_scalar("SELECT id FROM issues WHERE workspace=1")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count FROM issues WHERE id=?")
                .bind(iid)
                .fetch_one(&db)
                .await
                .unwrap(),
            2
        );

        // copytruncate 轮转后新文件包含尾部旧行 l2 与一行新 l3，文件总长小于原游标触发新代次
        let l3 = "[2026-12-31 10:00:02] ERROR db 77 timeout\n";
        let new_content = format!("{l2}{l3}");
        assert!(new_content.len() < (l1.len() + l2.len()));
        fs::write(&log, &new_content).unwrap();
        ingest(&db, 1).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count FROM issues WHERE id=?")
                .bind(iid)
                .fetch_one(&db)
                .await
                .unwrap(),
            3,
            "轮转机带过来的 l2 不应重复计数，l3 计 1 次"
        );
    }

    #[tokio::test]
    async fn rename_recreate_rotation_detects_new_file_identity() {
        let tmp = tempfile::tempdir().unwrap();
        let (db, _root, log, _data) = setup_env(tmp.path()).await;
        let l1 = "[2026-12-31 10:00:00] ERROR alpha failed\n";
        fs::write(&log, l1).unwrap();
        ingest(&db, 1).await.unwrap();
        let alpha_id: i64 = sqlx::query_scalar("SELECT id FROM issues WHERE workspace=1")
            .fetch_one(&db)
            .await
            .unwrap();

        // 重命名旧文件并新建同名日志文件：文件索引改变、且新文件大于旧游标
        let rotated_old = log.with_extension("log.1");
        fs::rename(&log, &rotated_old).unwrap();
        let filler = "INFO ".to_string() + &"x".repeat(l1.len() + 20) + "\n";
        let brand_new = format!("{filler}[2026-12-31 10:10:00] ERROR brand-new failure\n");
        assert!(brand_new.len() > l1.len());
        fs::write(&log, &brand_new).unwrap();
        ingest(&db, 1).await.unwrap();

        // 新文件里的 brand-new 异常必须被作为新问题入库，且不能去重跳过新行
        let new_issue_cnt: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM issues WHERE workspace=1 AND id<>?")
                .bind(alpha_id)
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(
            new_issue_cnt, 1,
            "rename 重建的新日志文件应识别为新代次并提取新异常"
        );
        let summary: String =
            sqlx::query_scalar("SELECT summary FROM runs ORDER BY id DESC LIMIT 1")
                .fetch_one(&db)
                .await
                .unwrap();
        assert!(summary.contains("轮换"), "{summary}");
    }

    #[tokio::test]
    async fn verification_needs_complete_scan_and_recurrence_transitions() {
        let tmp = tempfile::tempdir().unwrap();
        let (db, _root, log, _data) = setup_env(tmp.path()).await;
        let l1 = "[2026-12-31 11:00:00] ERROR pay failed 100\n";
        fs::write(&log, l1).unwrap();
        ingest(&db, 1).await.unwrap();
        let iid: i64 = sqlx::query_scalar("SELECT id FROM issues WHERE workspace=1")
            .fetch_one(&db)
            .await
            .unwrap();
        sqlx::query("UPDATE issues SET status='applied' WHERE id=?")
            .bind(iid)
            .execute(&db)
            .await
            .unwrap();

        // 非法转换：open/verifying 不能直接 close
        transition_issue(&db, iid, "verify").await.unwrap();
        let ev_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM issue_events WHERE issue=?")
            .bind(iid)
            .fetch_one(&db)
            .await
            .unwrap();
        assert!(transition_issue(&db, iid, "close").await.is_err());
        assert!(transition_issue(&db, iid, "apply").await.is_err());
        let ev_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM issue_events WHERE issue=?")
            .bind(iid)
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(ev_before, ev_after, "被拒绝的非法状态转换不能写入事件");
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT status FROM issues WHERE id=?")
                .bind(iid)
                .fetch_one(&db)
                .await
                .unwrap(),
            "verifying"
        );

        // 不完整扫描（未换行尾）不能推进为疑似解决
        fs::write(&log, format!("{l1}INFO unfin")).unwrap();
        ingest(&db, 1).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT status FROM issues WHERE id=?")
                .bind(iid)
                .fetch_one(&db)
                .await
                .unwrap(),
            "verifying"
        );

        // 完整扫描无复现 → 疑似解决 → 人工确认已解决
        fs::write(&log, format!("{l1}INFO unfin ok\nINFO done\n")).unwrap();
        ingest(&db, 1).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT status FROM issues WHERE id=?")
                .bind(iid)
                .fetch_one(&db)
                .await
                .unwrap(),
            "likely_resolved"
        );
        transition_issue(&db, iid, "close").await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT status FROM issues WHERE id=?")
                .bind(iid)
                .fetch_one(&db)
                .await
                .unwrap(),
            "resolved"
        );

        // 已解决后新发生同类异常 → 复发
        fs::write(
            &log,
            format!("{l1}INFO unfin ok\nINFO done\n[2026-12-31 11:05:00] ERROR pay failed 101\n"),
        )
        .unwrap();
        ingest(&db, 1).await.unwrap();
        let (st, cnt) =
            sqlx::query_as::<_, (String, i64)>("SELECT status,count FROM issues WHERE id=?")
                .bind(iid)
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(st, "regressed");
        assert_eq!(cnt, 2);

        // 验证期间出现新异常：立即转复发而不是疑似解决
        let cur: String = fs::read_to_string(&log).unwrap();
        let other_log = "[2026-12-31 12:00:00] ERROR totally-different boom\n";
        fs::write(&log, format!("{cur}{other_log}")).unwrap();
        ingest(&db, 1).await.unwrap();
        let iid2: i64 = sqlx::query_scalar("SELECT id FROM issues WHERE id<>?")
            .bind(iid)
            .fetch_one(&db)
            .await
            .unwrap();
        sqlx::query("UPDATE issues SET status='verifying',verify_count=count WHERE id=?")
            .bind(iid2)
            .execute(&db)
            .await
            .unwrap();
        let cur2: String = fs::read_to_string(&log).unwrap();
        fs::write(
            &log,
            format!("{cur2}[2026-12-31 12:01:00] ERROR totally-different boom\n"),
        )
        .unwrap();
        ingest(&db, 1).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT status FROM issues WHERE id=?")
                .bind(iid2)
                .fetch_one(&db)
                .await
                .unwrap(),
            "regressed",
            "验证期间出现新异常应转复发"
        );
    }

    #[tokio::test]
    async fn full_closed_loop_with_mock_gateway_dedup_apply_verify_close() {
        let tmp = tempfile::tempdir().unwrap();
        let (db, root, log, data) = setup_env(tmp.path()).await;
        let php_code = "<?php\nfunction total($items) {\n    $sum = 0;\n    foreach ($items as $it) { $sum += $it['price']; }\n    return $sum;\n}\n";
        fs::write(root.join("src/Cart.php"), php_code).unwrap();
        fs::write(
            &log,
            "[2026-12-31 13:00:00] app.ERROR: wrong total in /var/www/src/Cart.php on line 4\n",
        )
        .unwrap();
        ingest(&db, 1).await.unwrap();
        let iid: i64 = sqlx::query_scalar("SELECT id FROM issues WHERE workspace=1")
            .fetch_one(&db)
            .await
            .unwrap();

        let patch_json = json!({
            "summary": "漏加数量导致小计偏小",
            "root_cause": "未乘以 qty",
            "confidence": 88,
            "suggestions": ["改为 $it['price'] * $it['qty']"],
            "verification": "下单两件商品核对日志总金额",
            "patch": {
                "path": "src/Cart.php",
                "old": "    foreach ($items as $it) { $sum += $it['price']; }",
                "new": "    foreach ($items as $it) { $sum += $it['price'] * $it['qty']; }"
            }
        })
        .to_string();
        let body1 = json!({"choices":[{"message":{"content": patch_json}}]}).to_string();
        let inner2 = json!({"summary":"第二次结果"}).to_string();
        let body_n2 = json!({"choices":[{"message":{"content": inner2}}]}).to_string();
        let (base, hits, bodies, handle) =
            crate::model::mock_util::spawn_mock_gateway(2, move |n| {
                if n == 1 {
                    (200, body1.clone())
                } else {
                    (200, body_n2.clone())
                }
            });
        sqlx::query("UPDATE settings SET gateway=?,model='test-model' WHERE id=1")
            .bind(&base)
            .execute(&db)
            .await
            .unwrap();

        // 1. 上下文预览能定位源码
        let ctx = context_view(&db, iid).await.unwrap();
        assert_eq!(ctx["hasSource"], true, "warnings: {}", ctx["warnings"]);
        assert_eq!(ctx["source"][0]["path"], "src/Cart.php");
        let ctx_hash = ctx["contextHash"].as_str().unwrap().to_string();

        // 2. 陈旧 contextHash 拒绝发送（不请求网关）
        assert!(analyze(&db, iid, "stale-hash", false).await.is_err());
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        // 3. 正常分析：日志 + 源码一起发到网关并落库补丁
        let res = analyze(&db, iid, &ctx_hash, false).await.unwrap();
        assert_eq!(res["cached"], false);
        assert_eq!(res["hasPatch"], true);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert!(bodies.lock().unwrap()[0].contains("Cart.php"));
        assert!(bodies.lock().unwrap()[0].contains("wrong total"));
        let chk = patching::check(&db, iid).await.unwrap();
        assert_eq!(chk["canApply"], true, "{}", chk);

        // 4. 重复分析去重：输入未变化默认复用，不再发 HTTP
        let res2 = analyze(&db, iid, &ctx_hash, false).await.unwrap();
        assert_eq!(res2["cached"], true);
        assert_eq!(hits.load(Ordering::SeqCst), 1, "重复输入不得重复调用网关");

        // 5. 强制重新分析才发第二次请求
        let _ = analyze(&db, iid, &ctx_hash, true).await.unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        handle.join().unwrap();

        // 第二次返回无补丁，补丁列表只保留最新 proposed 且旧补丁已 superseded
        let proposed_cnt: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM patches WHERE issue=? AND state='proposed'")
                .bind(iid)
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(proposed_cnt, 0);

        // 重新用 force 走完整 apply→verify→scan→close（再用一个 mock 网关返回有效补丁）
        let patch_json2 = json!({
            "summary": "漏加数量",
            "patch": {"path":"src/Cart.php","old":"    foreach ($items as $it) { $sum += $it['price']; }","new":"    foreach ($items as $it) { $sum += $it['price'] * $it['qty']; }"}
        }).to_string();
        let body2 = json!({"choices":[{"message":{"content": patch_json2}}]}).to_string();
        let (base2, _h2, _b2, handle2) =
            crate::model::mock_util::spawn_mock_gateway(1, move |_| (200, body2.clone()));
        sqlx::query("UPDATE settings SET gateway=? WHERE id=1")
            .bind(&base2)
            .execute(&db)
            .await
            .unwrap();
        let ctx2 = context_view(&db, iid).await.unwrap();
        analyze(&db, iid, ctx2["contextHash"].as_str().unwrap(), true)
            .await
            .unwrap();
        handle2.join().unwrap();

        patching::apply(&db, &data, iid).await.unwrap();
        assert!(fs::read_to_string(root.join("src/Cart.php"))
            .unwrap()
            .contains("$it['qty']"));
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT status FROM issues WHERE id=?")
                .bind(iid)
                .fetch_one(&db)
                .await
                .unwrap(),
            "applied"
        );

        transition_issue(&db, iid, "verify").await.unwrap();
        ingest(&db, 1).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT status FROM issues WHERE id=?")
                .bind(iid)
                .fetch_one(&db)
                .await
                .unwrap(),
            "likely_resolved"
        );
        transition_issue(&db, iid, "close").await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT status FROM issues WHERE id=?")
                .bind(iid)
                .fetch_one(&db)
                .await
                .unwrap(),
            "resolved"
        );

        // 验证失败分支：网络/HTTP 错误使状态进入 analysis_failed，并禁止应用补丁
        let (base3, _h3, _b3, handle3) =
            crate::model::mock_util::spawn_mock_gateway(1, |_| (500, "{}".into()));
        sqlx::query("UPDATE settings SET gateway=? WHERE id=1")
            .bind(&base3)
            .execute(&db)
            .await
            .unwrap();
        sqlx::query("UPDATE issues SET status='open' WHERE id=?")
            .bind(iid)
            .execute(&db)
            .await
            .unwrap();
        let ctx3 = context_view(&db, iid).await.unwrap();
        assert!(
            analyze(&db, iid, ctx3["contextHash"].as_str().unwrap(), true)
                .await
                .is_err()
        );
        handle3.join().unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT status FROM issues WHERE id=?")
                .bind(iid)
                .fetch_one(&db)
                .await
                .unwrap(),
            "analysis_failed"
        );
        assert!(patching::apply(&db, &data, iid).await.is_err());
        // 之前的分析结论文本保留供参考
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT analysis FROM issues WHERE id=?")
                .bind(iid)
                .fetch_one(&db)
                .await
                .unwrap(),
            "漏加数量"
        );
    }
}
