use regex::Regex;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::Path,
    sync::OnceLock,
};

pub struct Batch {
    pub notice: String,
    pub entries: Vec<Entry>,
    pub anchor: String,
    /// 文件系统文件身份（卷+文件索引/inode），用于识别日志轮换后新建的文件；编辑历史字节不会改变它。
    pub file_id: String,
    pub meta_len: u64,
    pub offset: u64,
    pub start: u64,
    /// 完整读完当前文件全部字节且文件大小在读取期间未变化（每条被消费行均以换行结尾、未触及读取上限）。
    pub complete: bool,
}

pub struct Entry {
    pub fingerprint: String,
    /// 仅每组在批内首次出现时携带，降低重复日志的内存占用。
    pub text: String,
    pub context_logs: String,
    pub log_time: String,
    pub line_hash: String,
    pub end_offset: u64,
}

fn stamp_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\[?\d{4}-\d\d-\d\d[ T][\d:.+Z-]+\]?\s*").unwrap())
}
fn time_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\[?(\d{4}[-/]\d{1,2}[-/]\d{1,2}[ T]\d{1,2}:\d{2}:\d{2}(?:\.\d+)?)").unwrap()
    })
}
fn level_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(error|critical|alert|emergency|fatal|panic|exception|[a-z]+exception|[a-z]+error)\b")
            .unwrap()
    })
}
fn secret_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)(authorization|password|passwd|pwd|secret|token|(?:api|access)[_-]?key|signature|cookie|bearer|private[_ -]?key)["'\s:=]+.*|sk-[a-z0-9_-]+|[\w.+-]+@[\w.-]+|\b\d{7,}\b"#).unwrap())
}
fn variable_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\b(?:[a-f0-9-]{16,}|\d+)\b").unwrap())
}
fn trace_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(?:\s+\S.*|at\s+\S|#\d+\s|Stack trace:|Caused by:|SQLSTATE\[|in\s+\S+\s+on\s+line)")
            .unwrap()
    })
}

pub fn mask_secrets(input: &str) -> String {
    secret_re().replace_all(input, "[已脱敏]").into_owned()
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn anchor(f: &mut File, offset: u64) -> std::io::Result<String> {
    let start = offset.saturating_sub(512);
    f.seek(SeekFrom::Start(start))?;
    let mut buf = vec![0; (offset - start) as usize];
    f.read_exact(&mut buf)?;
    Ok(sha256_hex(&buf))
}

fn file_identity(file: &File, _meta: &fs::Metadata) -> String {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        #[repr(C)]
        struct ByHandleFileInformation {
            _attrs: u32,
            _c_l: u32,
            _c_h: u32,
            _a_l: u32,
            _a_h: u32,
            _w_l: u32,
            _w_h: u32,
            volume_serial_number: u32,
            _size_h: u32,
            _size_l: u32,
            _links: u32,
            index_high: u32,
            index_low: u32,
        }
        extern "system" {
            fn GetFileInformationByHandle(
                handle: *mut std::ffi::c_void,
                info: *mut ByHandleFileInformation,
            ) -> i32;
        }
        let mut info = ByHandleFileInformation {
            _attrs: 0,
            _c_l: 0,
            _c_h: 0,
            _a_l: 0,
            _a_h: 0,
            _w_l: 0,
            _w_h: 0,
            volume_serial_number: 0,
            _size_h: 0,
            _size_l: 0,
            _links: 0,
            index_high: 0,
            index_low: 0,
        };
        let ok = unsafe {
            GetFileInformationByHandle(file.as_raw_handle() as *mut std::ffi::c_void, &mut info)
        };
        if ok != 0 {
            return format!(
                "win:{}:{}:{}",
                info.volume_serial_number, info.index_high, info.index_low
            );
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        return format!("unix:{}:{}", _meta.dev(), _meta.ino());
    }
    let _ = file;
    String::new()
}

fn fingerprint_key(stripped: &str) -> String {
    // 先将数字归一化为 # 再脱敏，避免 7 位以上数字变成 [已脱敏] 后与短数字行指纹不同。
    let normalized = variable_re().replace_all(stripped, "#");
    sha256_hex(mask_secrets(&normalized).as_bytes())
}

pub fn scan_file(path: &Path, offset: u64, previous: &str) -> std::io::Result<Batch> {
    let mut f = File::open(path)?;
    let meta = f.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::other("not a file"));
    }
    let file_id = file_identity(&f, &meta);
    let meta_len = meta.len();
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
        buf.truncate(end + 1);
    }

    let mut entries: Vec<Entry> = Vec::new();
    let mut first_index: HashMap<String, usize> = HashMap::new();
    let mut groups: BTreeSet<String> = BTreeSet::new();
    let mut recent: VecDeque<String> = VecDeque::new();
    let mut current_fp: Option<String> = None;
    let mut trace_left = 0usize;
    let mut used = 0usize;

    for raw_line in buf.split_inclusive(|&c| c == b'\n') {
        if !raw_line.ends_with(b"\n") {
            break;
        }
        let raw_no_eol = String::from_utf8_lossy(&raw_line[..raw_line.len() - 1]);
        let raw_trim = raw_no_eol.trim_end_matches('\r').trim();
        let stripped = stamp_re().replace(raw_trim, "").into_owned();

        if !level_re().is_match(&stripped) {
            if trace_left > 0 && !raw_trim.is_empty() && trace_re().is_match(raw_trim) {
                if let Some(idx) = current_fp
                    .as_ref()
                    .and_then(|k| first_index.get(k))
                    .copied()
                {
                    let addition = format!("\n{}", mask_secrets(raw_trim));
                    let cur = &entries[idx].context_logs;
                    if cur.chars().count() + addition.chars().count() <= 4000 {
                        entries[idx].context_logs = format!("{cur}{addition}");
                    }
                }
                trace_left -= 1;
                used += raw_line.len();
                continue;
            }
            trace_left = 0;
            current_fp = None;
            if !raw_trim.is_empty() {
                recent.push_back(mask_secrets(raw_trim).chars().take(400).collect());
                while recent.len() > 3 {
                    recent.pop_front();
                }
            }
            used += raw_line.len();
            continue;
        }

        if groups.len() >= 500 {
            let key = fingerprint_key(&stripped);
            if !groups.contains(&key) {
                break;
            }
        }

        used += raw_line.len();
        let end_offset = start + used as u64;
        let text = mask_secrets(&stripped)
            .chars()
            .take(1200)
            .collect::<String>();
        let key = fingerprint_key(&stripped);
        groups.insert(key.clone());
        let line_hash = sha256_hex(raw_no_eol.as_bytes());

        if first_index.contains_key(&key) {
            entries.push(Entry {
                fingerprint: key.clone(),
                text: String::new(),
                context_logs: String::new(),
                log_time: String::new(),
                line_hash,
                end_offset,
            });
            trace_left = 8;
        } else {
            let mut ctx_lines: Vec<&str> = recent.iter().map(|s| s.as_str()).collect();
            ctx_lines.push(stripped.as_str());
            let context_logs = mask_secrets(&ctx_lines.join("\n"))
                .chars()
                .take(4000)
                .collect::<String>();
            let log_time = time_re()
                .captures(raw_trim)
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().to_string())
                .unwrap_or_default();
            let idx = entries.len();
            first_index.insert(key.clone(), idx);
            entries.push(Entry {
                fingerprint: key.clone(),
                text,
                context_logs,
                log_time,
                line_hash,
                end_offset,
            });
            trace_left = 16;
        }
        current_fp = Some(key);
        recent.clear();
    }

    let offset = start + used as u64;
    let meta_after = f.metadata()?.len();
    let more_lines = buf[used..].contains(&b'\n') || start + (buf.len() as u64) < meta_after;
    let notice = if more_lines {
        " · 仍有未读日志，请继续扫描".to_string()
    } else if used < buf.len() {
        " · 末行未结束，等待换行".to_string()
    } else {
        String::new()
    };
    let complete = offset == meta.len() && meta_after == meta.len();
    Ok(Batch {
        notice,
        entries,
        anchor: anchor(&mut f, offset)?,
        file_id,
        meta_len,
        offset,
        start,
        complete,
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
        assert!(!b.complete);
        std::fs::write(f.path(), "ERROR pwd=hidden\nERROR /?access_key=hidden\n").unwrap();
        let next = scan_file(f.path(), b.offset, &b.anchor).unwrap();
        assert_eq!(next.entries.len(), 2);
        assert!(next
            .entries
            .iter()
            .all(|r| r.text.is_empty() || !r.text.contains("hidden")));
        assert!(next.complete);
    }
    #[test]
    fn rotation() {
        let f = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(f.path(), "ERROR old\n").unwrap();
        let b = scan_file(f.path(), 0, "").unwrap();
        std::fs::write(f.path(), "ERROR new\n").unwrap();
        let next = scan_file(f.path(), b.offset, &b.anchor).unwrap();
        assert_eq!(next.entries[0].text, "ERROR new");
        assert_eq!(next.start, 0);
        assert!(next.complete);
    }
    #[test]
    fn groups_and_masks() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(),"[2026-12-01 02:03:00] production.ERROR: User 123 missing token=private\nINFO ok\n[2026-12-01 02:03:04] production.ERROR: User 124 missing token=private\n").unwrap();
        let batch = scan_file(file.path(), 0, "").unwrap();
        let texts: Vec<_> = batch
            .entries
            .iter()
            .filter(|e| !e.text.is_empty())
            .collect();
        assert_eq!(texts.len(), 1);
        assert_eq!(batch.entries.len(), 2);
        assert!(!texts[0].text.contains("private"));
        assert_eq!(texts[0].log_time, "2026-12-01 02:03:00");
        assert!(scan_file(file.path(), batch.offset, &batch.anchor)
            .unwrap()
            .entries
            .is_empty());
    }
    #[test]
    fn captures_stack_context_and_masks_it() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(
            file.path(),
            "INFO request start password=abc\n[2026-12-01 02:03:00] app.ERROR: boom at src/Order.php:10\n  #0 src/Order.php(10): run() token=secretval\n  #1 {main}\nINFO done\n",
        )
        .unwrap();
        let batch = scan_file(file.path(), 0, "").unwrap();
        assert_eq!(batch.entries.len(), 1);
        let ctx = &batch.entries[0].context_logs;
        assert!(ctx.contains("INFO request start"), "{ctx}");
        assert!(ctx.contains("src/Order.php"), "{ctx}");
        assert!(!ctx.contains("abc"), "{ctx}");
        assert!(!ctx.contains("secretval"), "{ctx}");
        assert_eq!(batch.offset, std::fs::metadata(file.path()).unwrap().len());
        assert!(batch.complete);
    }

    #[test]
    fn non_error_lines_advance_cursor_to_eof() {
        let f = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(
            f.path(),
            "INFO start\nWARN debug note\nERROR boom\n  at app.rs:1\nINFO tail line\n",
        )
        .unwrap();
        let b = scan_file(f.path(), 0, "").unwrap();
        assert_eq!(
            b.offset,
            std::fs::metadata(f.path()).unwrap().len(),
            "INFO/堆栈行也必须推进消费游标"
        );
        assert!(b.complete);
        assert_eq!(b.entries.len(), 1);
        let b2 = scan_file(f.path(), b.offset, &b.anchor).unwrap();
        assert_eq!(b2.offset, b.offset);
        assert!(b2.entries.is_empty());
        assert!(b2.complete);
    }
}
