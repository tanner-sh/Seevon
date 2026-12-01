//! Markdown 纯文本提取与类型化工作空间引用抽取。
//!
//! 支持提取：
//! - Jira 问题键（`PROJ-123`）
//! - 内部文档链接（`ws://doc/<id>`）
//! - 自主任务链接（`ws://task/<id>`）
//! - Confluence 页面地址（`pageId=<id>`）

use std::sync::LazyLock;

use regex::Regex;

static ISSUE_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[^A-Za-z0-9_\-])([A-Z][A-Z0-9_]{1,19}-[1-9][0-9]{0,6})(?:$|[^A-Za-z0-9_])").unwrap());
static DOC_LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"ws://doc/([A-Za-z0-9_\-]+)").unwrap());
static TASK_LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"ws://task/([A-Za-z0-9_\-]+)").unwrap());
static WIKI_PAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"pageId=([0-9]+)").unwrap());

static MD_IMAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"!\[[^\]]*\]\([^)]*\)").unwrap());
static MD_LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[([^\]]*)\]\([^)]*\)").unwrap());
static MD_MARKS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^\s{0,3}(#{1,6}\s|>\s?|[-*+]\s(\[[ xX]\]\s)?|\d+\.\s)|[*_~`|]|^-{3,}$").unwrap());

/// 提取正文引用的 `(target_type, target_id)` 列表并保持去重后的出现顺序。
pub fn extract_references(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut push = |target_type: &str, target_id: &str| {
        let item = (target_type.to_string(), target_id.to_string());
        if !out.contains(&item) {
            out.push(item);
        }
    };

    let mut rest = text;
    while let Some(caps) = ISSUE_KEY.captures(rest) {
        let m = caps.get(1).unwrap();
        push("jira", m.as_str());
        rest = &rest[m.end()..];
    }
    for caps in DOC_LINK.captures_iter(text) {
        push("doc", &caps[1]);
    }
    for caps in TASK_LINK.captures_iter(text) {
        push("task", &caps[1]);
    }
    for caps in WIKI_PAGE.captures_iter(text) {
        push("wiki", &caps[1]);
    }
    out
}

/// 去除 Markdown 标记得到纯文本（用于 FTS5 索引与列表摘要）。
pub fn plain_text(markdown: &str) -> String {
    let text = MD_IMAGE.replace_all(markdown, "");
    let text = MD_LINK.replace_all(&text, "$1");
    let text = MD_MARKS.replace_all(&text, "");
    text.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
}

/// 将纯文本备注按空行分段转为安全的 Markdown 文本（用于待办纯文本备注平滑升级为富文本）。
pub fn plain_to_markdown(plain: &str) -> String {
    plain
        .replace("\r\n", "\n")
        .split("\n\n")
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| p.lines().map(str::trim_end).collect::<Vec<_>>().join("  \n"))
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_typed_references() {
        let refs = extract_references(
            "见 PROJ-21398 与 ABC-1、[说明](ws://doc/1234-ab)、[任务](ws://task/t-9) http://w/pages/viewpage.action?pageId=987",
        );
        assert!(refs.contains(&("jira".into(), "PROJ-21398".into())));
        assert!(refs.contains(&("jira".into(), "ABC-1".into())));
        assert!(refs.contains(&("doc".into(), "1234-ab".into())));
        assert!(refs.contains(&("task".into(), "t-9".into())));
        assert!(refs.contains(&("wiki".into(), "987".into())));
        assert_eq!(refs.len(), 5);
        assert!(extract_references("A-1").is_empty());
    }

    #[test]
    fn strips_markdown() {
        let md = "# 标题\n\n- [x] **完成** 的 `代码`\n> 引用\n\n![图](ws://asset/1) [链接](https://x)";
        assert_eq!(plain_text(md), "标题\n完成 的 代码\n引用\n链接");
    }
}
