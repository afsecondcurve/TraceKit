use serde_json::{json, Value};
use sqlx::{
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
    Row, SqlitePool,
};
use std::path::Path;
pub type Result<T> = std::result::Result<T, String>;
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
    sqlx::raw_sql(include_str!("schema.sql"))
        .execute(&db)
        .await
        .map_err(db_err)?;
    Ok(db)
}
pub async fn workspaces(db: &SqlitePool) -> Result<Vec<Value>> {
    let mut out = vec![];
    for w in sqlx::query("SELECT id,name,dir,log_path FROM workspaces ORDER BY id")
        .fetch_all(db)
        .await
        .map_err(db_err)?
    {
        let id = w.get::<i64, _>(0);
        let issues=sqlx::query("SELECT id,evidence,count,last_seen,resolved,analysis FROM issues WHERE workspace=? ORDER BY last_seen DESC,id DESC").bind(id).fetch_all(db).await.map_err(db_err)?.into_iter().map(|r|{
 let text=r.get::<String,_>(1);let title:String=text.chars().take(100).collect();json!({"id":r.get::<i64,_>(0),"title":title,"evidence":text,"count":r.get::<i64,_>(2),"lastSeen":r.get::<i64,_>(3),"resolved":r.get::<bool,_>(4),"analysis":r.get::<String,_>(5)})}).collect::<Vec<_>>();
        let history = sqlx::query(
            "SELECT time,summary FROM runs WHERE workspace=? ORDER BY id DESC LIMIT 100",
        )
        .bind(id)
        .fetch_all(db)
        .await
        .map_err(db_err)?
        .into_iter()
        .map(|r| json!({"time":r.get::<i64,_>(0),"summary":r.get::<String,_>(1)}))
        .collect::<Vec<_>>();
        out.push(json!({"id":id,"name":w.get::<String,_>(1),"dir":w.get::<String,_>(2),"logPath":w.get::<String,_>(3),"issues":issues,"history":history}));
    }
    Ok(out)
}
pub async fn ingest(db: &SqlitePool, id: i64) -> Result<()> {
    let (path, offset, anchor): (String, i64, String) =
        sqlx::query_as("SELECT log_path,cursor,anchor FROM workspaces WHERE id=?")
            .bind(id)
            .fetch_one(db)
            .await
            .map_err(db_err)?;
    let anchor_scan = anchor.clone();
    let batch = tokio::task::spawn_blocking(move || {
        crate::logs::scan_file(Path::new(&path), offset as u64, &anchor_scan)
    })
    .await
    .map_err(|_| "日志任务中断")?;
    let Ok(batch) = batch else {
        sqlx::query(
            "INSERT INTO runs(workspace,summary) VALUES(?,'扫描失败：文件不可读或单行超过 8 MiB')",
        )
        .bind(id)
        .execute(db)
        .await
        .map_err(db_err)?;
        return Err("日志读取失败，请检查路径、权限和单行大小".into());
    };
    let mut tx = db.begin().await.map_err(db_err)?;
    let changed =
        sqlx::query("UPDATE workspaces SET cursor=?,anchor=? WHERE id=? AND cursor=? AND anchor=?")
            .bind(batch.offset as i64)
            .bind(&batch.anchor)
            .bind(id)
            .bind(offset)
            .bind(&anchor)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
    if changed.rows_affected() != 1 {
        return Err("扫描基线变化，请重试".into());
    }
    let total: i64 = batch.rows.iter().map(|r| r.count).sum();
    let summary = format!(
        "本批新增 {total} 条异常 · {} 个问题组 · 已读至 {} 字节{}",
        batch.rows.len(),
        batch.offset,
        batch.notice
    );
    for row in batch.rows {
        sqlx::query("INSERT INTO issues(workspace,fingerprint,evidence,count,last_seen) VALUES(?,?,?,?,unixepoch()) ON CONFLICT(workspace,fingerprint) DO UPDATE SET count=count+excluded.count, last_seen=excluded.last_seen, resolved=0, analysis=CASE WHEN evidence=excluded.evidence THEN analysis ELSE '' END,evidence=excluded.evidence").bind(id).bind(row.fingerprint).bind(row.text).bind(row.count).execute(&mut *tx).await.map_err(db_err)?;
    }
    sqlx::query("INSERT INTO runs(workspace,summary) VALUES(?,?)")
        .bind(id)
        .bind(summary)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    tx.commit().await.map_err(db_err)
}
#[cfg(test)]
mod tests {
    use super::*;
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
}
