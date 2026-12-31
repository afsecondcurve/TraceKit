use regex::Regex;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};
pub struct Batch {
    pub notice: &'static str,
    pub rows: Vec<Group>,
    pub anchor: String,
    pub offset: u64,
}
pub struct Group {
    pub fingerprint: String,
    pub text: String,
    pub count: i64,
}
fn anchor(f: &mut File, offset: u64) -> std::io::Result<String> {
    let start = offset.saturating_sub(512);
    f.seek(SeekFrom::Start(start))?;
    let mut buf = vec![0; (offset - start) as usize];
    f.read_exact(&mut buf)?;
    Ok(format!("{:x}", Sha256::digest(buf)))
}
pub fn scan_file(path: &Path, offset: u64, previous: &str) -> std::io::Result<Batch> {
    let mut f = File::open(path)?;
    let meta = f.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::other("not a file"));
    }
    let start = if offset > 0 && offset <= meta.len() && anchor(&mut f, offset)? == previous {
        offset
    } else {
        0
    };
    f.seek(SeekFrom::Start(start))?;
    const LIMIT: u64 = 8 * 1024 * 1024;
    let mut buf = Vec::new();
    (&mut f).take(LIMIT + 1).read_to_end(&mut buf)?;
    if buf.len() > LIMIT as usize {
        let end = buf[..LIMIT as usize]
            .iter()
            .rposition(|&c| c == b'\n')
            .ok_or_else(|| std::io::Error::other("oversized line"))?;
        buf.truncate(end + 1)
    }
    let level=Regex::new(r"(?i)\b(error|critical|alert|emergency|fatal|panic|exception|[a-z]+exception|[a-z]+error)\b").unwrap();
    let stamp = Regex::new(r"^\[?\d{4}-\d\d-\d\d[ T][\d:.+Z-]+\]?\s*").unwrap();
    let secret=Regex::new(r#"(?i)(authorization|password|passwd|pwd|secret|token|(?:api|access)[_-]?key|signature|cookie|bearer|private[_ -]?key)["'\s:=]+.*|sk-[a-z0-9_-]+|[\w.+-]+@[\w.-]+|\b\d{7,}\b"#).unwrap();
    let variable = Regex::new(r"(?i)\b(?:[a-f0-9-]{16,}|\d+)\b").unwrap();
    let mut rows = BTreeMap::new();
    let mut used = 0;
    for line in buf.split_inclusive(|&c| c == b'\n') {
        if rows.len() >= 500 || !line.ends_with(b"\n") {
            break;
        }
        used += line.len();
        let s = String::from_utf8_lossy(line);
        let s = stamp.replace(s.trim(), "");
        if !level.is_match(&s) {
            continue;
        }
        let text = secret
            .replace_all(&s, "[已脱敏]")
            .chars()
            .take(1200)
            .collect::<String>();
        let key = format!(
            "{:x}",
            Sha256::digest(variable.replace_all(&text, "#").as_bytes())
        );
        let group = rows.entry(key.clone()).or_insert(Group {
            fingerprint: key,
            text,
            count: 0,
        });
        group.count += 1;
    }
    let offset = start + used as u64;
    Ok(Batch {
        notice: if buf[used..].contains(&b'\n') || start + (buf.len() as u64) < meta.len() {
            " · 仍有未读日志，请继续扫描"
        } else if used < buf.len() {
            " · 末行未结束，等待换行"
        } else {
            ""
        },
        rows: rows.into_values().collect(),
        offset,
        anchor: anchor(&mut f, offset)?,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn partial_line() {
        let f = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(f.path(), "ERR").unwrap();
        let b = scan_file(f.path(), 0, "").unwrap();
        assert_eq!(b.offset, 0);
        std::fs::write(f.path(), "ERROR pwd=hidden\nERROR /?access_key=hidden\n").unwrap();
        let next = scan_file(f.path(), b.offset, &b.anchor).unwrap();
        assert_eq!(next.rows.len(), 2);
        assert!(next.rows.iter().all(|r| !r.text.contains("hidden")));
    }
    #[test]
    fn rotation() {
        let f = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(f.path(), "ERROR old\n").unwrap();
        let b = scan_file(f.path(), 0, "").unwrap();
        std::fs::write(f.path(), "ERROR new\n").unwrap();
        assert_eq!(
            scan_file(f.path(), b.offset, &b.anchor).unwrap().rows[0].text,
            "ERROR new"
        );
    }
    #[test]
    fn groups_and_masks() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(),"[2026-12-01 02:03:00] production.ERROR: User 123 missing token=private\nINFO ok\n[2026-12-01 02:03:04] production.ERROR: User 124 missing token=private\n").unwrap();
        let batch = scan_file(file.path(), 0, "").unwrap();
        assert_eq!(batch.rows.len(), 1);
        assert_eq!(batch.rows[0].count, 2);
        assert!(!batch.rows[0].text.contains("private"));
        assert!(scan_file(file.path(), batch.offset, &batch.anchor)
            .unwrap()
            .rows
            .is_empty());
    }
}
