//! Resolve inline path:line references against regular blobs of the candidate tree.
//! No Agent-supplied path is ever opened on the host or used as a Git argument.
use crate::worktree::{PreparedWorkspace, run_git};
use seevon_core::{Error, Result};
use serde::Serialize;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::Path;

// Long answers often cite many ranges of the same file. Bound Git reads separately.
const MAX_REFERENCES: usize = 256;
const MAX_BLOBS: usize = 64;

fn source_text(bytes: &[u8]) -> Option<Cow<'_, str>> {
    if bytes.contains(&0) {
        return None;
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => Some(Cow::Borrowed(text)),
        Err(_) => encoding_rs::GB18030.decode_without_bom_handling_and_without_replacement(bytes),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceReference {
    pub label: String,
    pub path: Option<String>,
    pub line: usize,
    pub excerpt: String,
    pub problem: Option<String>,
}

fn locations(answer: &str) -> Vec<(String, String, usize, usize)> {
    let mut refs = Vec::new();
    for word in answer.split(|c: char| !c.is_alphanumeric() && !"_./-:$".contains(c)) {
        let Some((file, range)) = word.rsplit_once(':') else {
            continue;
        };
        let file = file.strip_prefix("./").unwrap_or(file);
        if !file.contains('.')
            || file.starts_with(['/', '.'])
            || file.contains("..")
            || file.contains(':')
            || file.len() > 512
        {
            continue;
        }
        let range = range.trim_end_matches('.');
        let (start, end) = range.split_once('-').unwrap_or((range, range));
        let (Ok(start), Ok(end)) = (start.parse::<usize>(), end.parse::<usize>()) else {
            continue;
        };
        let item = (
            word.trim_end_matches('.').to_string(),
            file.to_string(),
            start,
            end,
        );
        if !refs.contains(&item) {
            refs.push(item);
        }
        if refs.len() > MAX_REFERENCES {
            break;
        }
    }
    refs
}

pub async fn resolve(
    ws: &PreparedWorkspace,
    tree: &str,
    answer: &str,
    preview: bool,
) -> Result<Vec<SourceReference>> {
    let refs = locations(answer);
    if refs.is_empty() || ws.repo_path.is_none() {
        return Ok(vec![]);
    }
    if !matches!(tree.len(), 40 | 64) || !tree.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::Other("无效的候选版本".into()));
    }
    let repo = ws.repo_path.as_ref().unwrap();
    let listing = run_git(repo, &["ls-tree", "-rlz", tree]).await?;
    let mut files = Vec::new();
    for entry in listing.stdout.split(|b| *b == 0) {
        let Ok(entry) = std::str::from_utf8(entry) else {
            continue;
        };
        let Some((meta, path)) = entry.split_once('\t') else {
            continue;
        };
        let mut fields = meta.split_whitespace();
        if !matches!(fields.next(), Some("100644" | "100755"))
            || fields.next() != Some("blob")
            || ws.relative_to_scope(path).is_none()
            || path.split('/').any(|p| p.starts_with('.'))
            || crate::worktree::is_sensitive_secret_filename(path)
        {
            continue;
        }
        if let (Some(oid), Some(size)) = (fields.next(), fields.next())
            && size.parse::<usize>().is_ok_and(|n| n <= 1024 * 1024)
        {
            files.push((path, oid));
        }
    }
    let mut result = vec![];
    let mut by_blob = BTreeMap::<&str, Vec<(usize, usize)>>::new();
    for (label, file, line, end) in refs {
        let mut reference = SourceReference {
            label,
            path: None,
            line,
            excerpt: String::new(),
            problem: None,
        };
        let matches = files
            .iter()
            .filter(|(path, _)| Path::new(path).ends_with(&file))
            .collect::<Vec<_>>();
        let exact = matches
            .iter()
            .find(|(p, _)| *p == file || ws.relative_to_scope(p) == Some(&file));
        if result.len() >= MAX_REFERENCES {
            reference.problem = Some(format!("超过 {MAX_REFERENCES} 条引用，未全部核查"));
        } else if matches.is_empty() {
            reference.problem = Some("版本或范围内没有可预览的文件".into());
        } else if matches.len() > 1 && exact.is_none() {
            reference.problem = Some("存在同名文件，请补充相对路径".into());
        } else {
            let (path, oid) = exact.copied().unwrap_or(matches[0]);
            if by_blob.len() >= MAX_BLOBS && !by_blob.contains_key(oid) {
                reference.problem = Some(format!("超过 {MAX_BLOBS} 个源码文件，未全部核查"));
            } else {
                reference.path = Some(path.to_string());
                by_blob.entry(oid).or_default().push((result.len(), end));
            }
        }
        result.push(reference);
    }
    // Read each pinned blob once, keeping at most one decoded file in memory.
    for (oid, ranges) in by_blob {
        let blob = run_git(repo, &["cat-file", "blob", oid]).await?;
        let text = source_text(&blob.stdout);
        let lines = text.as_deref().map(|t| t.lines().collect::<Vec<_>>());
        for (index, end) in ranges {
            let reference = &mut result[index];
            let line = reference.line;
            let Some(lines) = lines.as_ref() else {
                reference.path = None;
                reference.problem = Some("文件为二进制或编码不受支持".into());
                continue;
            };
            if line == 0 || end < line || end > lines.len() {
                reference.path = None;
                reference.problem = Some("行号越界".into());
            } else if preview {
                reference.excerpt = lines[line - 1..end]
                    .iter()
                    .take(20)
                    .enumerate()
                    .map(|(i, s)| {
                        format!("{}  {}", line + i, s.chars().take(240).collect::<String>())
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_decoding_preserves_utf8_and_gbk_and_rejects_binary() {
        let text = "示例代码\r\n第二行";
        let (bytes, _, _) = encoding_rs::GBK.encode(text);
        assert_eq!(source_text(&bytes).as_deref(), Some(text));
        assert_eq!(source_text(text.as_bytes()).as_deref(), Some(text));
        assert!(source_text(b"hello\0world").is_none());
        assert!(source_text(&[0x81]).is_none());
    }
}
