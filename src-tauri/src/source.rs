use crate::logs::{mask_secrets, sha256_hex};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_FILES: usize = 4;
const MAX_TOTAL_CHARS: usize = 24_000;
const WINDOW_RADIUS: usize = 20;

#[derive(Clone, Serialize, Deserialize)]
pub struct SourceSnippet {
    pub path: String,
    #[serde(rename = "startLine")]
    pub start_line: usize,
    #[serde(rename = "endLine")]
    pub end_line: usize,
    pub content: String,
    pub sha256: String,
}

pub struct CollectedSource {
    pub snippets: Vec<SourceSnippet>,
    pub warnings: Vec<String>,
    /// 规范化相对路径 → 原始 UTF-8 全文（未脱敏），仅留在后端用于精确校验补丁与哈希，不外发。
    pub raw_files: HashMap<String, String>,
}

pub fn is_sensitive_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    if n == ".env" || n.starts_with(".env.") {
        return true;
    }
    for ext in [".key", ".pem", ".p12", ".pfx", ".keystore", ".jks"] {
        if n.ends_with(ext) {
            return true;
        }
    }
    if ["id_rsa", "id_ed25519", "id_ecdsa", "id_dsa"]
        .iter()
        .any(|p| n.starts_with(p))
    {
        return true;
    }
    matches!(
        n.as_str(),
        "credentials"
            | "credentials.json"
            | "credentials.yaml"
            | "credentials.yml"
            | "secrets.json"
            | "secrets.yaml"
            | "secrets.yml"
            | ".npmrc"
            | ".pypirc"
    )
}

pub fn normalize_rel_path(input: &str) -> Result<String, String> {
    let raw = input.trim();
    if raw.is_empty() || raw.chars().count() > 512 {
        return Err("路径为空或过长".into());
    }
    if raw.chars().any(|c| c.is_control()) || raw.contains(':') {
        return Err("路径包含非法字符".into());
    }
    let unified = raw.replace('\\', "/");
    if unified.starts_with('/') || unified.starts_with("~") {
        return Err("仅接受工作区内相对路径".into());
    }
    let mut parts = Vec::new();
    for seg in unified.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err("路径不允许包含 .. 上级目录".into());
        }
        parts.push(seg);
    }
    if parts.is_empty() {
        return Err("路径为空".into());
    }
    Ok(parts.join("/"))
}

pub fn is_within_root(root: &Path, target: &Path) -> bool {
    let r: Vec<_> = root.components().collect();
    let t: Vec<_> = target.components().collect();
    if t.len() < r.len() {
        return false;
    }
    r.iter().zip(t.iter()).all(|(a, b)| {
        if cfg!(windows) {
            a.as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
        } else {
            a == b
        }
    })
}

/// 解析并校验文件必须位于工作区根目录内、非敏感、大小受限的普通文件。
pub fn resolve_safe(root: &Path, rel: &str) -> Result<(PathBuf, String), String> {
    let normalized = normalize_rel_path(rel)?;
    let file_name = normalized.rsplit('/').next().unwrap_or("");
    if is_sensitive_name(file_name) {
        return Err("敏感文件已拒绝读取或写入".into());
    }
    let canonical_root =
        fs::canonicalize(root).map_err(|_| "工作区源码目录不可访问".to_string())?;
    if !canonical_root.is_dir() {
        return Err("工作区源码路径不是目录".into());
    }
    let candidate = canonical_root.join(&normalized);
    let canonical_target =
        fs::canonicalize(&candidate).map_err(|_| "目标文件不存在或不可访问".to_string())?;
    if !is_within_root(&canonical_root, &canonical_target) {
        return Err("目标路径越出工作区目录，已拒绝".into());
    }
    let meta = fs::metadata(&canonical_target).map_err(|_| "无法读取目标文件元数据".to_string())?;
    if !meta.is_file() {
        return Err("目标不是普通文件".into());
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err("文件超过 512 KiB 安全上限".into());
    }
    Ok((canonical_target, normalized))
}

pub fn read_utf8_file(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|_| "读取文件失败".to_string())?;
    if bytes.contains(&0) {
        return Err("二进制文件不支持".into());
    }
    String::from_utf8(bytes).map_err(|_| "非 UTF-8 编码文件不支持自动补丁".to_string())
}

fn ref_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?:[A-Za-z]:[\\/])?[A-Za-z0-9_.\\/-]+\.(?:php|ts|tsx|js|jsx|mjs|cjs|py|rs|go|java|cs|rb|vue|kt|swift|c|cc|cpp|h)(?:[:(](\d+))?").unwrap()
    })
}
fn php_line_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"in\s+([^\s'"]+\.php)\s+on\s+line\s+(\d+)"#).unwrap())
}

fn trim_line_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[:(]\d+$").unwrap())
}

fn extract_refs(text: &str) -> Vec<(String, Option<usize>)> {
    let mut out: Vec<(String, Option<usize>)> = Vec::new();
    let mut seen = BTreeSet::new();
    for cap in php_line_re().captures_iter(text) {
        if let (Some(p), Some(l)) = (cap.get(1), cap.get(2)) {
            let line = l.as_str().parse::<usize>().ok();
            if seen.insert(p.as_str().to_string()) {
                out.push((p.as_str().to_string(), line));
            }
        }
    }
    for cap in ref_re().captures_iter(text) {
        let full = cap.get(0).map(|m| m.as_str()).unwrap_or("");
        let p = trim_line_re().replace(full, "").into_owned();
        let line = cap.get(1).and_then(|m| m.as_str().parse::<usize>().ok());
        if seen.insert(p.clone()) {
            out.push((p, line));
        }
        if out.len() >= 12 {
            break;
        }
    }
    out
}

fn skip_dir_name(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "node_modules"
                | "vendor"
                | "target"
                | "dist"
                | "build"
                | "out"
                | "coverage"
                | "__pycache__"
        )
}

/// 有界目录遍历按文件名定位：不跟随符号链接目录、跳过依赖/构建/隐藏目录、限制深度与总条目数。
fn find_by_basename(root: &Path, basename: &str, suffix_hint: &str) -> Vec<String> {
    let mut results: Vec<String> = Vec::new();
    if basename.is_empty() || is_sensitive_name(basename) {
        return results;
    }
    let canonical_root = match fs::canonicalize(root) {
        Ok(p) if p.is_dir() => p,
        _ => return results,
    };
    let mut stack = vec![(canonical_root.clone(), 0usize)];
    let mut visited = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        if depth > 10 || visited > 30_000 || results.len() >= 8 {
            continue;
        }
        let rd = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(_) => continue,
        };
        let mut entries: Vec<fs::DirEntry> = rd.filter_map(|e| e.ok()).collect();
        entries.sort_by_key(|e| e.path());
        for entry in entries {
            visited += 1;
            if visited > 30_000 {
                break;
            }
            let ft = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            if ft.is_symlink() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let path = entry.path();
            if ft.is_dir() {
                if depth < 10 && !skip_dir_name(&name) {
                    stack.push((path, depth + 1));
                }
            } else if ft.is_file() && name == basename {
                if let Ok(rel) = path.strip_prefix(&canonical_root) {
                    let rel_str = rel.to_string_lossy().replace('\\', "/");
                    if !suffix_hint.is_empty()
                        && suffix_hint != basename
                        && !rel_str.ends_with(&format!("/{suffix_hint}"))
                    {
                        continue;
                    }
                    results.push(rel_str);
                }
            }
        }
    }
    results.sort();
    results.dedup();
    results.truncate(2);
    results
}

fn locate_file(root: &Path, raw_ref: &str) -> Result<(PathBuf, String, String), String> {
    let cleaned = raw_ref
        .trim_matches(|c| c == '\'' || c == '"')
        .replace('\\', "/");
    let cleaned = cleaned.strip_prefix("./").unwrap_or(&cleaned);
    let segs: Vec<&str> = cleaned
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    let mut tries: Vec<String> = Vec::new();
    if let Ok(rel) = normalize_rel_path(cleaned) {
        tries.push(rel);
    } else {
        // 绝对路径（如 /var/www/app/src/a.php）按后缀逐步裁剪到工作区相对路径。
        for start in 0..segs.len() {
            if start == 0 && cleaned.contains(':') {
                continue;
            }
            tries.push(segs[start..].join("/"));
        }
    }
    let mut last_err = "未定位到文件".to_string();
    for rel in tries.into_iter().take(14) {
        match resolve_safe(root, &rel) {
            Ok((p, norm)) => match read_utf8_file(&p) {
                Ok(text) => return Ok((p, norm, text)),
                Err(e) => last_err = e,
            },
            Err(e) => last_err = e,
        }
    }
    if let Some(base) = segs.last() {
        let suffix_hint = if segs.len() >= 2 {
            segs[segs.len() - 2..].join("/")
        } else {
            String::new()
        };
        let mut by_name = find_by_basename(root, base, &suffix_hint);
        if by_name.is_empty() && !suffix_hint.is_empty() {
            by_name = find_by_basename(root, base, "");
        }
        for rel in by_name {
            if let Ok((p, norm)) = resolve_safe(root, &rel) {
                if let Ok(text) = read_utf8_file(&p) {
                    return Ok((p, norm, text));
                }
            }
        }
    }
    Err(last_err)
}

pub fn collect(root: &Path, evidence: &str, context_logs: &str) -> CollectedSource {
    let combined = format!("{evidence}\n{context_logs}");
    let refs = extract_refs(&combined);
    let mut snippets = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut raw_files = HashMap::new();
    let mut seen_paths = BTreeSet::new();
    let mut total_chars = 0usize;

    for (raw_ref, line) in refs {
        let (path, norm, raw) = match locate_file(root, &raw_ref) {
            Ok(v) => v,
            Err(e) => {
                let label: String = raw_ref.chars().take(80).collect();
                warnings.push(format!("未纳入源码 {label}：{e}"));
                continue;
            }
        };
        let _ = path;
        if seen_paths.contains(&norm) {
            continue;
        }
        let lines: Vec<&str> = raw.split('\n').collect();
        let total = lines.len().max(1);
        let (start, end) = match line {
            Some(l) if l > 0 => {
                let center = l.min(total);
                (
                    center.saturating_sub(WINDOW_RADIUS).max(1),
                    (center + WINDOW_RADIUS).min(total),
                )
            }
            _ => (1, total.min(60)),
        };
        let raw_slice = lines[start - 1..end].join("\n");
        let content = mask_secrets(&raw_slice);
        let len = content.chars().count();
        if snippets.len() >= MAX_FILES || total_chars + len > MAX_TOTAL_CHARS {
            warnings.push(format!("{norm} 未包含：已达源码上下文数量或长度预算"));
            continue;
        }
        total_chars += len;
        seen_paths.insert(norm.clone());
        snippets.push(SourceSnippet {
            path: norm.clone(),
            start_line: start,
            end_line: end,
            content,
            sha256: sha256_hex(raw.as_bytes()),
        });
        raw_files.insert(norm, raw);
    }
    CollectedSource {
        snippets,
        warnings,
        raw_files,
    }
}

pub fn context_hash(log_part: &str, snippets: &[SourceSnippet]) -> String {
    let mut parts: BTreeMap<&str, &str> = BTreeMap::new();
    let mut acc = String::from("v1\n");
    acc.push_str(log_part);
    for s in snippets {
        parts.insert(s.path.as_str(), s.content.as_str());
    }
    for (p, c) in parts {
        acc.push_str("\n---\n");
        acc.push_str(p);
        acc.push('\n');
        acc.push_str(c);
    }
    sha256_hex(acc.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_traversal_absolute_and_ads() {
        for bad in [
            "../outside.txt",
            "src/../../x.php",
            "C:/Windows/win.ini",
            "/etc/passwd",
            "src/a.php:stream",
            "a\\..\\b.php",
        ] {
            assert!(normalize_rel_path(bad).is_err(), "should reject {bad}");
        }
        assert_eq!(
            normalize_rel_path("src\\services\\Order.ts").unwrap(),
            "src/services/Order.ts"
        );
    }

    #[test]
    fn rejects_sensitive_and_outside_symlink_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("ws");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join(".env"), "APP_KEY=supersecret").unwrap();
        fs::write(root.join("server.pem"), "PRIVATE KEY").unwrap();
        assert!(resolve_safe(&root, ".env").is_err());
        assert!(resolve_safe(&root, "server.pem").is_err());

        let outside = dir.path().join("outside.php");
        fs::write(&outside, "<?php echo 'outside-secret';").unwrap();
        #[cfg(windows)]
        {
            let link = root.join("link.php");
            if std::os::windows::fs::symlink_file(&outside, &link).is_ok() {
                assert!(
                    resolve_safe(&root, "link.php").is_err(),
                    "symlink escape must be blocked"
                );
            }
        }
        #[cfg(unix)]
        {
            let link = root.join("link.php");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            assert!(resolve_safe(&root, "link.php").is_err());
        }
    }

    #[test]
    fn extracts_context_from_trace_and_abs_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir_all(root.join("src/services")).unwrap();
        let code: String = (1..=60)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(root.join("src/services/Order.php"), &code).unwrap();
        fs::create_dir_all(root.join("vendor")).unwrap();
        fs::write(root.join("vendor/Order.php"), "must not be used").unwrap();

        let collected = collect(
            &root,
            "production.ERROR: boom in /var/www/project/src/services/Order.php on line 30",
            "",
        );
        assert_eq!(
            collected.snippets.len(),
            1,
            "warnings: {:?}",
            collected.warnings
        );
        let s = &collected.snippets[0];
        assert_eq!(s.path, "src/services/Order.php");
        assert_eq!(s.start_line, 10);
        assert_eq!(s.end_line, 50);
        assert!(s.content.contains("line 30"));
        assert!(!s.content.contains("line 9\n"));
        assert!(collected.raw_files.get("src/services/Order.php").is_some());

        // 文件名兜底查找不会读取 vendor 目录
        let c2 = collect(
            &root,
            "Exception: failed",
            "at src/services/Order.php(25): run()\n",
        );
        assert_eq!(c2.snippets.len(), 1);
        assert!(!c2.snippets[0].content.contains("must not be used"));

        let c3 = collect(&root, "ERROR app/Secret.php:1 token=xyz", "");
        assert_eq!(c3.snippets.len(), 0);
    }

    #[test]
    fn redacts_secrets_in_snippet_and_never_reads_binary_or_env() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("config.ts"),
            "const token = 'abc';\nexport const x = 1;\n",
        )
        .unwrap();
        fs::write(dir.path().join("bin.rs"), [0u8, 159, 146, 150]).unwrap();
        fs::write(dir.path().join(".env"), "DB_PASSWORD=hidden").unwrap();
        let c = collect(&dir.path(), "TypeError at config.ts:1", "");
        assert_eq!(c.snippets.len(), 1);
        assert_eq!(c.snippets[0].start_line, 1);
        let cb = collect(&dir.path(), "fail at bin.rs:1", "");
        assert_eq!(cb.snippets.len(), 0);
        let ce = collect(&dir.path(), "fail at .env:1", "");
        assert_eq!(ce.snippets.len(), 0);
    }
}
